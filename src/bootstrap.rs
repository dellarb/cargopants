//! Native first-boot data-directory initialization and the early privilege drop.
//!
//! The image entry point starts as container root so a daemon-created,
//! root-owned empty `./data` bind mount can be initialized without a second
//! service, a shell snippet, or any manual `mkdir`/`chown` (docs/reference/production.md).
//! This runs *before* listeners bind or any worker launches, and it is the
//! only root code in the gateway:
//!
//! 1. Validate the real data directory through an `O_NOFOLLOW` fd. A missing
//!    directory is created (single level, mode `0711`); an empty directory is
//!    initialized to the runtime `10001:10001` pair at mode `0711` (chown only
//!    when started as root); a non-empty directory owned by the runtime pair
//!    is left byte-, owner- and mode-unchanged; anything else — populated
//!    data with another owner, a symlink, a non-directory — fails closed
//!    before anything is changed. Later startup applies the D49 app layout.
//! 2. Drop privileges: the bounding set first (needs `CAP_SETPCAP` while
//!    still root) down to the supervisor set (D49,
//!    [`crate::isolation::SUPERVISOR_CAPS`]), then supplementary groups, gid
//!    and uid to the runtime pair, keeping only that set permitted and
//!    effective; inheritable and ambient are cleared.
//! 3. Verify the drop (uid/gid/groups and all five capability sets: exactly
//!    the supervisor set, never more) and fail closed if anything cannot be
//!    guaranteed. Only then may the process serve — the long-running gateway
//!    is never root, and every worker runs as its own app identity with no
//!    capabilities at all (D49).
//!
//! A process started directly as the runtime pair (no root step) cannot hold
//! the supervisor set, so it cannot give apps their own identities and
//! refuses to serve. Any other starting identity refuses too.

use anyhow::{Context, Result, bail, ensure};
use std::fs::{DirBuilder, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::naming::CONTAINER_UID;

/// The runtime uid/gid pair (the same number for both; docs/reference/naming.md).
const TARGET_UID: u32 = CONTAINER_UID;
const TARGET_GID: u32 = CONTAINER_UID;
/// D49: app workers (their own uids) must be able to traverse `./data` to
/// reach their own directories; nothing at the top level is readable to them.
const DATA_MODE: u32 = 0o711;

const PR_CAPBSET_READ: i32 = 23;
const PR_CAPBSET_DROP: i32 = 24;
const PR_CAP_AMBIENT: i32 = 47;
const PR_CAP_AMBIENT_IS_SET: usize = 1;
const PR_CAP_AMBIENT_CLEAR_ALL: usize = 4;
const CAP_VERSION_3: u32 = 0x2008_0522;

fn ids() -> (u32, u32, u32, u32) {
    unsafe {
        (
            libc::getuid(),
            libc::geteuid(),
            libc::getgid(),
            libc::getegid(),
        )
    }
}

/// How the process may start serving, decided from its real/effective ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartMode {
    /// Root: initialize an empty data dir, then drop to the runtime pair.
    Root,
    /// Already the runtime pair: cannot hold the supervisor capabilities.
    Direct,
    /// Anything else never serves.
    Refuse,
}

fn start_mode(ruid: u32, euid: u32, rgid: u32, egid: u32) -> StartMode {
    if ruid == 0 && euid == 0 && rgid == 0 && egid == 0 {
        StartMode::Root
    } else if ruid == TARGET_UID && euid == TARGET_UID && rgid == TARGET_GID && egid == TARGET_GID {
        StartMode::Direct
    } else {
        StartMode::Refuse
    }
}

/// Supplementary groups may only ever be the runtime gid (or none).
fn groups_ok(groups: &[u32]) -> bool {
    groups.iter().all(|&g| g == TARGET_GID)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataAction {
    /// Empty and correctly owned but differently mode'd: set `0711`, nothing else.
    TightenEmptyMode,
    /// Empty and wrongly owned: chown to the runtime pair, then mode `0711`.
    InitializeEmpty,
    /// Populated and correctly owned: never touched.
    LeaveExisting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataRefusal {
    /// Populated data with another owner: never chowned or chmodded.
    NonEmptyWrongOwner,
    /// Empty but wrongly owned and this process may not chown it.
    EmptyWrongOwner,
}

/// The whole data-directory policy as a pure decision (tested below).
/// `allow_chown` is true only on the root start path.
fn decide(
    owner_uid: u32,
    owner_gid: u32,
    mode: u32,
    empty: bool,
    allow_chown: bool,
) -> Result<DataAction, DataRefusal> {
    let correct = owner_uid == TARGET_UID && owner_gid == TARGET_GID;
    if correct {
        if empty && mode != DATA_MODE {
            Ok(DataAction::TightenEmptyMode)
        } else {
            Ok(DataAction::LeaveExisting)
        }
    } else if !empty {
        Err(DataRefusal::NonEmptyWrongOwner)
    } else if allow_chown {
        Ok(DataAction::InitializeEmpty)
    } else {
        Err(DataRefusal::EmptyWrongOwner)
    }
}

fn recovery_guidance() -> String {
    format!(
        "On a plain Docker host fix it outside the container: for a new \
         directory `sudo install -d -m 0711 -o {TARGET_UID} -g {TARGET_GID} <data-dir>`; \
         for your own restored backup `sudo chown {TARGET_UID}:{TARGET_GID} <data-dir>` \
         (the top-level directory only). Never make the directory world-writable. \
         See docs/reference/production.md."
    )
}

/// Entry point for the serving process: validate the data directory, then
/// guarantee the process is the non-root runtime user holding exactly the
/// supervisor capability set (D49).
pub fn prepare_for_serve(data_dir: &Path) -> Result<()> {
    let (ruid, euid, rgid, egid) = ids();
    match start_mode(ruid, euid, rgid, egid) {
        StartMode::Refuse => bail!(
            "bootstrap: the gateway must start as root (the image default, which \
             initializes a fresh empty data directory and drops to {TARGET_UID}:{TARGET_GID} \
             before serving); got uid {ruid}/{euid} gid {rgid}/{egid}. Refusing to serve."
        ),
        StartMode::Direct => bail!(
            "bootstrap: started directly as {TARGET_UID}:{TARGET_GID}, so the gateway cannot \
             hold the capabilities it needs to run each app as its own user (D49: {}). Start \
             with the image default user (root entry, `user: \"0:0\"`) and the Compose \
             capability set; the gateway drops to {TARGET_UID}:{TARGET_GID} before serving. \
             See docs/reference/production.md. Refusing to serve.",
            supervisor_names()
        ),
        StartMode::Root => {
            init_data_dir(data_dir, true)?;
            drop_to_runtime_pair(crate::isolation::supervisor_mask())?;
            eprintln!(
                "bootstrap: privileges dropped to uid {TARGET_UID} gid {TARGET_GID}; \
                 kept only the supervisor capabilities {}",
                supervisor_names()
            );
            Ok(())
        }
    }
}

fn supervisor_names() -> String {
    crate::isolation::SUPERVISOR_CAPS
        .iter()
        .map(|(_, n)| *n)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The Compose healthcheck execs as the container user (root); drop to the
/// runtime pair before probing so even the probe process is non-root.
/// A non-root start needs no change. Failure fails the probe closed.
pub fn drop_root_for_probe() -> Result<()> {
    if ids().1 == 0 {
        drop_to_runtime_pair(0)?;
    }
    Ok(())
}

fn supplementary_groups() -> Result<Vec<u32>> {
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    ensure!(count >= 0, "bootstrap: getgroups failed");
    let mut groups = vec![0; count as usize];
    let written = unsafe { libc::getgroups(count, groups.as_mut_ptr()) };
    ensure!(written == count, "bootstrap: getgroups failed");
    Ok(groups)
}

/// Open the data directory without following a final-component symlink.
/// The raw io error is returned so the caller can tell "missing" apart from
/// the refuse-on-sight cases with accurate messages.
fn open_data_dir(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_DIRECTORY)
        .open(path)
}

/// True when the directory behind `fd` has no entries at all (dotfiles count).
fn dir_is_empty(fd: &File) -> Result<bool> {
    let dup = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    ensure!(dup >= 0, "bootstrap: cannot duplicate the data dir fd");
    // SAFETY: `dup` is a fresh owned fd; fdopendir takes ownership of it and
    // closedir releases it. readdir's result is only read while valid.
    let dir = unsafe { libc::fdopendir(dup) };
    if dir.is_null() {
        unsafe { libc::close(dup) };
        bail!("bootstrap: cannot read the data directory");
    }
    let mut empty = true;
    loop {
        // readdir reports errors only via errno; clear it each round so a
        // stale value cannot be mistaken for an end-of-directory error.
        unsafe { *libc::__errno_location() = 0 };
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                unsafe { libc::closedir(dir) };
                bail!("bootstrap: cannot list the data directory: {err}");
            }
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let name = name.to_bytes();
        if name != b"." && name != b".." {
            empty = false;
            break;
        }
    }
    unsafe { libc::closedir(dir) };
    Ok(empty)
}

fn fstat_pair(fd: &File) -> Result<(u32, u32, u32)> {
    let meta = fd.metadata()?;
    ensure!(meta.is_dir(), "bootstrap: data path is not a directory");
    Ok((meta.uid(), meta.gid(), meta.mode() & 0o7777))
}

fn init_data_dir(path: &Path, allow_chown: bool) -> Result<()> {
    let file = match open_data_dir(path) {
        Ok(f) => f,
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            bail!(
                "bootstrap: {} is a symlink; replace it with a real directory. {}",
                path.display(),
                recovery_guidance()
            )
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOTDIR) => {
            bail!(
                "bootstrap: {} is not a directory; point the data path at a \
                 directory. {}",
                path.display(),
                recovery_guidance()
            )
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) && !allow_chown => {
            bail!(
                "bootstrap: data directory {} does not exist and this process \
                 may not create it; mount it (Docker creates a missing bind \
                 source) or start with the image default user. {}",
                path.display(),
                recovery_guidance()
            )
        }
        Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
            // Single-level creation at mode 0711; owned by root for now and
            // handed to the runtime pair below as a verified-empty directory.
            DirBuilder::new()
                .mode(DATA_MODE)
                .create(path)
                .with_context(|| {
                    format!(
                        "bootstrap: cannot create missing data directory {} (parent \
                         missing or not writable?)",
                        path.display()
                    )
                })?;
            eprintln!(
                "bootstrap: created missing data directory {} mode 0711",
                path.display()
            );
            open_data_dir(path)
                .with_context(|| format!("bootstrap: cannot open {}", path.display()))?
        }
        Err(e) if e.raw_os_error() == Some(libc::EACCES) => {
            let owner = match std::fs::symlink_metadata(path) {
                Ok(m) => format!("owned by {}:{}", m.uid(), m.gid()),
                Err(_) => "owner unreadable".to_string(),
            };
            if allow_chown {
                bail!(
                    "bootstrap: cannot open {} (permission denied; {owner}): the \
                     container capability set lacks DAC_OVERRIDE (or the mount \
                     is read-only, or the user-namespace mapping is unsupported), \
                     so a fresh empty directory owned by another user cannot be \
                     verified or initialized. {}",
                    path.display(),
                    recovery_guidance()
                )
            } else {
                bail!(
                    "bootstrap: cannot open {} (permission denied; {owner}): as \
                     the runtime user this process cannot read or chown a \
                     directory owned by another user, so a fresh empty directory \
                     cannot be initialized from here; start with the image \
                     default user (root bootstrap) or pre-create the host \
                     directory owned by the host UID/GID that maps to \
                     {TARGET_UID}. {}",
                    path.display(),
                    recovery_guidance()
                )
            }
        }
        Err(e) => {
            return Err(e).with_context(|| format!("bootstrap: cannot open {}", path.display()));
        }
    };
    let (uid, gid, mode) = fstat_pair(&file)?;
    let empty = dir_is_empty(&file)?;
    match decide(uid, gid, mode, empty, allow_chown) {
        Err(DataRefusal::NonEmptyWrongOwner) => bail!(
            "bootstrap: {} contains data but is owned by {uid}:{gid}, not \
             {TARGET_UID}:{TARGET_GID}; refusing to change it (existing data is \
             never chowned or chmodded, recursively or otherwise). {}",
            path.display(),
            recovery_guidance()
        ),
        Err(DataRefusal::EmptyWrongOwner) => bail!(
            "bootstrap: {} is empty but owned by {uid}:{gid}, not \
             {TARGET_UID}:{TARGET_GID}, and this process started as the runtime \
             user so it cannot chown it; start with the image default user \
             (root bootstrap) or pre-create the host directory owned by the \
             host UID/GID that maps to {TARGET_UID}. {}",
            path.display(),
            recovery_guidance()
        ),
        Ok(DataAction::LeaveExisting) => Ok(()),
        Ok(DataAction::TightenEmptyMode) => {
            set_mode(&file, DATA_MODE).context("bootstrap: cannot set mode 0711")?;
            verify_after_init(path, &file, true)?;
            eprintln!(
                "bootstrap: set mode 0711 on empty data directory {}",
                path.display()
            );
            Ok(())
        }
        Ok(DataAction::InitializeEmpty) => {
            // Only now, on a verified-empty fd: hand the one directory (never
            // its contents — there are none) to the runtime pair.
            if unsafe { libc::fchown(file.as_raw_fd(), TARGET_UID, TARGET_GID) } != 0 {
                let err = std::io::Error::last_os_error();
                bail!(
                    "bootstrap: cannot chown empty {} from {uid}:{gid} to \
                     {TARGET_UID}:{TARGET_GID}: {err}. An unsupported \
                     user-namespace mapping or a missing CHOWN capability \
                     cannot be initialized automatically. {}",
                    path.display(),
                    recovery_guidance()
                );
            }
            set_mode(&file, DATA_MODE).context("bootstrap: cannot set mode 0711")?;
            verify_after_init(path, &file, true)?;
            eprintln!(
                "bootstrap: initialized empty data directory {} from {uid}:{gid} \
                 to {TARGET_UID}:{TARGET_GID} mode 0711",
                path.display()
            );
            Ok(())
        }
    }
}

fn set_mode(file: &File, mode: u32) -> std::io::Result<()> {
    if unsafe { libc::fchmod(file.as_raw_fd(), mode) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Re-read the fd after an initialization write: still empty (for an empty
/// action), correctly owned, and — when `expect_mode` — exactly `0711`.
fn verify_after_init(path: &Path, file: &File, expect_mode: bool) -> Result<()> {
    let (uid, gid, mode) = fstat_pair(file)?;
    ensure!(
        uid == TARGET_UID && gid == TARGET_GID,
        "bootstrap: {} is owned by {uid}:{gid} after initialization, expected \
         {TARGET_UID}:{TARGET_GID}; refusing to serve",
        path.display()
    );
    if expect_mode {
        ensure!(
            mode == DATA_MODE,
            "bootstrap: {} has mode {mode:o} after initialization, expected \
             0711; refusing to serve",
            path.display()
        );
        ensure!(
            dir_is_empty(file)?,
            "bootstrap: {} gained entries during initialization; refusing to serve",
            path.display()
        );
    }
    Ok(())
}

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

fn capget() -> Result<(CapData, CapData)> {
    let header = CapHeader {
        version: CAP_VERSION_3,
        pid: 0,
    };
    let mut data = [CapData::default(), CapData::default()];
    let rc = unsafe { libc::syscall(libc::SYS_capget, &header, data.as_mut_ptr()) };
    ensure!(rc == 0, "bootstrap: capget failed");
    Ok((data[0], data[1]))
}

/// Drop every capability named by `PR_CAPBSET_READ` from the bounding set,
/// except those in `keep`. Absent capabilities are skipped (dropping one
/// unprivileged is EPERM).
fn drop_bounding_set(keep: u64) -> Result<()> {
    for cap in 0..64u32 {
        let present = unsafe { libc::prctl(PR_CAPBSET_READ, cap as usize, 0, 0, 0) };
        if present < 0 {
            break; // beyond CAP_LAST_CAP
        }
        if present == 1 && keep & (1 << cap) == 0 {
            let rc = unsafe { libc::prctl(PR_CAPBSET_DROP, cap as usize, 0, 0, 0) };
            ensure!(
                rc == 0,
                "bootstrap: cannot drop capability {cap} from the bounding set"
            );
        }
    }
    Ok(())
}

/// Set permitted = effective = `keep`, inheritable empty, ambient cleared.
fn set_capabilities(keep: u64) -> Result<()> {
    let header = CapHeader {
        version: CAP_VERSION_3,
        pid: 0,
    };
    let (lo, hi) = (keep as u32, (keep >> 32) as u32);
    let data = [
        CapData {
            effective: lo,
            permitted: lo,
            inheritable: 0,
        },
        CapData {
            effective: hi,
            permitted: hi,
            inheritable: 0,
        },
    ];
    let rc = unsafe { libc::syscall(libc::SYS_capset, &header, data.as_ptr()) };
    ensure!(rc == 0, "bootstrap: cannot set the capability sets");
    let rc = unsafe { libc::prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL, 0, 0, 0) };
    ensure!(
        rc == 0,
        "bootstrap: cannot clear the ambient capability set"
    );
    Ok(())
}

/// Exactly `keep` in permitted, effective and bounding; nothing inheritable
/// or ambient.
fn verify_capabilities(keep: u64) -> Result<()> {
    let (lo, hi) = capget()?;
    let eff = lo.effective as u64 | (hi.effective as u64) << 32;
    let prm = lo.permitted as u64 | (hi.permitted as u64) << 32;
    let inh = lo.inheritable as u64 | (hi.inheritable as u64) << 32;
    ensure!(
        eff == keep && prm == keep && inh == 0,
        "bootstrap: capabilities other than the supervisor set remain after the \
         privilege drop (effective {eff:#x}, permitted {prm:#x}, inheritable {inh:#x}, \
         expected {keep:#x}); refusing to serve"
    );
    for cap in 0..64u32 {
        let present = unsafe { libc::prctl(PR_CAPBSET_READ, cap as usize, 0, 0, 0) };
        if present < 0 {
            break;
        }
        ensure!(
            present == 0 || keep & (1 << cap) != 0,
            "bootstrap: capability {cap} remains in the bounding set; refusing to serve"
        );
        let ambient =
            unsafe { libc::prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_IS_SET, cap as usize, 0, 0) };
        ensure!(
            ambient == 0,
            "bootstrap: capability {cap} remains ambient; refusing to serve"
        );
    }
    Ok(())
}

fn verify_runtime_state(keep: u64) -> Result<()> {
    let (ruid, euid, rgid, egid) = ids();
    ensure!(
        ruid == TARGET_UID && euid == TARGET_UID && rgid == TARGET_GID && egid == TARGET_GID,
        "bootstrap: process is uid {ruid}/{euid} gid {rgid}/{egid} after the \
         privilege drop, expected {TARGET_UID}/{TARGET_GID}; refusing to serve"
    );
    let groups = supplementary_groups()?;
    ensure!(
        groups_ok(&groups),
        "bootstrap: supplementary groups {groups:?} survived the privilege drop; \
         refusing to serve"
    );
    verify_capabilities(keep)
}

/// Root → runtime pair keeping exactly `keep` (D49; `0` for the probe). The
/// bounding set goes first (dropping it needs CAP_SETPCAP, held only while
/// still root); KEEPCAPS carries the permitted set across setuid, then the
/// sets are pinned to `keep` and verified. Any failure leaves the process
/// unserved.
fn drop_to_runtime_pair(keep: u64) -> Result<()> {
    drop_bounding_set(keep).context(
        "bootstrap: cannot drop the capability bounding set before dropping \
         privileges (CAP_SETPCAP missing from the container capability set?); \
         refusing to serve",
    )?;
    if keep != 0 {
        ensure!(
            unsafe { libc::prctl(libc::PR_SET_KEEPCAPS, 1, 0, 0, 0) } == 0,
            "bootstrap: cannot keep capabilities across the uid change"
        );
    }
    let gid = TARGET_GID as libc::gid_t;
    if unsafe { libc::setgroups(1, &gid) } != 0 {
        bail!(
            "bootstrap: cannot set supplementary groups: {}",
            std::io::Error::last_os_error()
        );
    }
    if unsafe { libc::setgid(gid) } != 0 {
        bail!(
            "bootstrap: cannot drop gid to {TARGET_GID}: {}",
            std::io::Error::last_os_error()
        );
    }
    if unsafe { libc::setuid(TARGET_UID as libc::uid_t) } != 0 {
        bail!(
            "bootstrap: cannot drop uid to {TARGET_UID}: {}",
            std::io::Error::last_os_error()
        );
    }
    let missing = {
        let (lo, hi) = capget()?;
        keep & !(lo.permitted as u64 | (hi.permitted as u64) << 32)
    };
    ensure!(
        missing == 0,
        "bootstrap: the container does not grant the supervisor capabilities \
         (missing mask {missing:#x}; need {}). Add them to the container's capability \
         set (they are all in Docker's default set; see compose.yaml). Refusing to serve.",
        supervisor_names()
    );
    set_capabilities(keep)?;
    unsafe { libc::prctl(libc::PR_SET_KEEPCAPS, 0, 0, 0, 0) };
    verify_runtime_state(keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_modes_are_exact() {
        assert_eq!(start_mode(0, 0, 0, 0), StartMode::Root);
        assert_eq!(
            start_mode(TARGET_UID, TARGET_UID, TARGET_GID, TARGET_GID),
            StartMode::Direct
        );
        for ids in [
            (0, TARGET_UID, 0, TARGET_GID),
            (TARGET_UID, 0, TARGET_GID, 0),
            (1000, 1000, 1000, 1000),
            (TARGET_UID, TARGET_UID, 0, 0),
            (0, 0, TARGET_GID, TARGET_GID),
        ] {
            assert_eq!(
                start_mode(ids.0, ids.1, ids.2, ids.3),
                StartMode::Refuse,
                "{ids:?}"
            );
        }
    }

    #[test]
    fn groups_may_only_be_the_runtime_gid() {
        assert!(groups_ok(&[]));
        assert!(groups_ok(&[TARGET_GID]));
        assert!(!groups_ok(&[0]));
        assert!(!groups_ok(&[TARGET_GID, 0]));
    }

    #[test]
    fn data_decisions_never_touch_populated_or_misowned_data() {
        // Correct owner: populated data is preserved exactly, any mode.
        assert_eq!(
            decide(TARGET_UID, TARGET_GID, 0o755, false, true),
            Ok(DataAction::LeaveExisting)
        );
        assert_eq!(
            decide(TARGET_UID, TARGET_GID, 0o777, false, false),
            Ok(DataAction::LeaveExisting)
        );
        // Correct owner, empty: only the mode is tightened.
        assert_eq!(
            decide(TARGET_UID, TARGET_GID, 0o777, true, false),
            Ok(DataAction::TightenEmptyMode)
        );
        assert_eq!(
            decide(TARGET_UID, TARGET_GID, 0o711, true, false),
            Ok(DataAction::LeaveExisting)
        );
        assert_eq!(
            decide(TARGET_UID, TARGET_GID, 0o700, true, false),
            Ok(DataAction::TightenEmptyMode)
        );
        // Wrong owner, populated: refused on both start paths.
        assert_eq!(
            decide(0, 0, 0o700, false, true),
            Err(DataRefusal::NonEmptyWrongOwner)
        );
        assert_eq!(
            decide(1000, 1000, 0o755, false, false),
            Err(DataRefusal::NonEmptyWrongOwner)
        );
        // Wrong owner, empty: chown only with root rights.
        assert_eq!(
            decide(0, 0, 0o755, true, true),
            Ok(DataAction::InitializeEmpty)
        );
        assert_eq!(
            decide(0, 0, 0o755, true, false),
            Err(DataRefusal::EmptyWrongOwner)
        );
        // A gid-only mismatch is still a mismatch.
        assert_eq!(
            decide(TARGET_UID, 0, 0o700, false, true),
            Err(DataRefusal::NonEmptyWrongOwner)
        );
    }
}
