//! D91: directory trees walked and removed through directory descriptors, one open at a
//! time. App code can nest directories past `PATH_MAX` (each `mkdir`/`rename` call stays
//! under it), and a path-based walk then fails for good: storage is never counted and a
//! deleted app can never be cleaned up. Here a path is only ever one name long, and the
//! way back up is `..` of the directory just finished, so depth costs memory, not
//! descriptors or path length. Symbolic links are never followed.

use std::{
    ffi::{CStr, CString},
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};

fn cvt(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

fn open_dir_at(dir: libc::c_int, name: &CStr) -> io::Result<OwnedFd> {
    // SAFETY: `name` is NUL-terminated; the descriptor is owned right away.
    let fd = cvt(unsafe {
        libc::openat(
            dir,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// What `process` does with the non-directory entries of one directory.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Measure,
    Remove,
}

/// Handle every entry of `fd` that is not a directory; return the names of the directories.
fn process(fd: &OwnedFd, mode: Mode, total: &mut u64, files: &mut u64) -> io::Result<Vec<CString>> {
    // SAFETY: the duplicate is handed to `fdopendir`, which owns it until `closedir`.
    let dup = cvt(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) })?;
    let stream = unsafe { libc::fdopendir(dup) };
    if stream.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(dup) };
        return Err(e);
    }
    let mut names = Vec::new();
    let result = loop {
        unsafe { *libc::__errno_location() = 0 };
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let e = io::Error::last_os_error();
            break if e.raw_os_error() == Some(0) {
                Ok(())
            } else {
                Err(e)
            };
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        names.push(name.to_owned());
    };
    unsafe { libc::closedir(stream) };
    result?;
    let mut dirs = Vec::new();
    for name in names {
        // SAFETY: zeroed `stat` is a valid out-parameter.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                fd.as_raw_fd(),
                name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if let Err(e) = cvt(rc) {
            if e.raw_os_error() == Some(libc::ENOENT) {
                continue; // gone since it was listed
            }
            return Err(e);
        }
        match st.st_mode & libc::S_IFMT {
            libc::S_IFDIR => dirs.push(name),
            kind => match mode {
                Mode::Measure => {
                    if kind == libc::S_IFREG {
                        *files += 1;
                        *total = total.saturating_add(st.st_size as u64);
                    }
                }
                Mode::Remove => {
                    let rc = unsafe { libc::unlinkat(fd.as_raw_fd(), name.as_ptr(), 0) };
                    if let Err(e) = cvt(rc)
                        && e.raw_os_error() != Some(libc::ENOENT)
                    {
                        return Err(e);
                    }
                }
            },
        }
    }
    Ok(dirs)
}

/// Make a directory this process owns writable again (release trees are sealed read-only).
fn unseal(fd: &OwnedFd) -> io::Result<()> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
    if st.st_uid == unsafe { libc::geteuid() } {
        cvt(unsafe { libc::fchmod(fd.as_raw_fd(), 0o700) })?;
    }
    Ok(())
}

fn walk(root: &Path, mode: Mode, files: &mut u64) -> io::Result<u64> {
    let croot = CString::new(root.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if let Err(e) = cvt(unsafe { libc::lstat(croot.as_ptr(), &mut st) }) {
        return if mode == Mode::Remove && e.kind() == io::ErrorKind::NotFound {
            Ok(0)
        } else {
            Err(e)
        };
    }
    if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        if mode == Mode::Remove {
            cvt(unsafe { libc::unlink(croot.as_ptr()) })?;
        }
        return Ok(0);
    }
    let mut cur = open_dir_at(libc::AT_FDCWD, &croot)?;
    let mut total = 0u64;
    if mode == Mode::Remove {
        unseal(&cur)?;
    }
    // One frame per directory on the way down: its name and the subdirectories still to do.
    let mut frames: Vec<(CString, Vec<CString>)> =
        vec![(CString::default(), process(&cur, mode, &mut total, files)?)];
    loop {
        let next = frames.last_mut().and_then(|f| f.1.pop());
        if let Some(name) = next {
            let child = match open_dir_at(cur.as_raw_fd(), &name) {
                Ok(c) => c,
                Err(e) if e.raw_os_error() == Some(libc::ENOENT) => continue,
                Err(e) => return Err(e),
            };
            if mode == Mode::Remove {
                unseal(&child)?;
            }
            let pending = process(&child, mode, &mut total, files)?;
            frames.push((name, pending));
            cur = child;
            continue;
        }
        let (name, _) = frames.pop().expect("a frame per open directory");
        if frames.is_empty() {
            break;
        }
        let parent = open_dir_at(cur.as_raw_fd(), c"..")?;
        cur = parent;
        if mode == Mode::Remove {
            cvt(unsafe { libc::unlinkat(cur.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) })?;
        }
    }
    drop(cur);
    if mode == Mode::Remove {
        cvt(unsafe { libc::rmdir(croot.as_ptr()) })?;
    }
    Ok(total)
}

/// Sum of regular-file sizes below `dir`; symlinks are never followed.
pub fn walk_bytes(dir: &Path) -> io::Result<u64> {
    walk(dir, Mode::Measure, &mut 0)
}

pub(crate) fn measure(dir: &Path, files: &mut u64) -> io::Result<u64> {
    walk(dir, Mode::Measure, files)
}

/// Remove a tree (or a single file); a missing path is success. Symlinks are removed, not followed.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    walk(path, Mode::Remove, &mut 0).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Nests directories past `PATH_MAX` with calls that each stay under it, as app code can:
    /// two chains of 9 x 250-byte names, one renamed beneath the other.
    fn deeper_than_path_max(root: &Path) -> u64 {
        let seg = "a".repeat(250);
        let chain = |top: &str| {
            let mut p = root.join(top);
            for _ in 0..9 {
                p = p.join(&seg);
            }
            fs::create_dir_all(&p).unwrap();
            p
        };
        let x = chain("x");
        let y = chain("y");
        fs::write(y.join("f"), [0u8; 4096]).unwrap();
        fs::rename(root.join("y"), x.join("y")).unwrap();
        4096
    }

    #[test]
    fn storage_walk_counts_a_tree_deeper_than_path_max() {
        let d = tempfile::tempdir().unwrap();
        let want = deeper_than_path_max(d.path());
        fs::write(d.path().join("top"), [1u8; 10]).unwrap();
        assert_eq!(walk_bytes(d.path()).unwrap(), want + 10);
        let mut files = 0;
        assert_eq!(measure(d.path(), &mut files).unwrap(), want + 10);
        assert_eq!(files, 2);
    }

    #[test]
    fn remove_tree_removes_a_tree_deeper_than_path_max() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join(".deleted-a-1");
        fs::create_dir(&t).unwrap();
        deeper_than_path_max(&t);
        remove_tree(&t).unwrap();
        assert!(!t.exists());
    }

    #[test]
    fn remove_tree_handles_sealed_trees_links_files_and_missing_paths() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("rel");
        fs::create_dir_all(t.join("a/b")).unwrap();
        fs::write(t.join("a/b/f"), b"x").unwrap();
        fs::write(t.join("g"), b"x").unwrap();
        let outside = d.path().join("keep");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("precious"), b"x").unwrap();
        symlink(&outside, t.join("a/link")).unwrap();
        for p in ["a/b", "a", ""] {
            fs::set_permissions(t.join(p), fs::Permissions::from_mode(0o555)).unwrap();
        }
        remove_tree(&t).unwrap();
        assert!(!t.exists());
        assert!(
            outside.join("precious").exists(),
            "links are never followed"
        );
        remove_tree(&t).unwrap(); // already gone
        let f = d.path().join("file");
        fs::write(&f, b"x").unwrap();
        remove_tree(&f).unwrap();
        assert!(!f.exists());
    }

    #[test]
    fn a_wide_tree_is_counted_once() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..50 {
            fs::create_dir_all(d.path().join(format!("d{i}/sub"))).unwrap();
            fs::write(d.path().join(format!("d{i}/sub/f")), [0u8; 100]).unwrap();
        }
        assert_eq!(walk_bytes(d.path()).unwrap(), 5000);
        assert!(walk_bytes(&d.path().join("missing")).is_err());
    }
}
