//! Shared D80 ZIP verification and extraction for capture, restore and import.

use super::{invalid, io_error, limit};
use crate::{
    activation::archive_error,
    error::ApiError,
    naming::{BACKUP_METADATA_FILE, MANIFEST_FILE},
    platform::Platform,
    release::{self, ArchiveError, Limits},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::fd::AsRawFd,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};
use zeroize::{Zeroize, Zeroizing};
use zip::ZipArchive;

/// D80: the optional plaintext variables of an archive (a JSON array of [`ArchivedVariable`]).
pub(crate) const VARIABLES: &str = "variables.json";
/// D80: the managed PocketBase identity (with its settings-encryption key and any pending
/// rotation), present exactly when the archive holds data.
pub(crate) const IDENTITY: &str = "identity.json";
pub(crate) const NATIVE_DATA: &str = "pb_data";
pub(crate) const RELEASE: &str = "release";
/// What one archive may hold, by where it came from.
pub(crate) struct Bounds {
    pub limits: Limits,
    /// The largest `backup.json`; the ZIP index may take twice this.
    pub metadata_bytes: u64,
    zip64: bool,
}
/// An uploaded archive: someone else's file, kept below the ZIP64 threshold.
pub(crate) const UPLOADED: Bounds = Bounds {
    limits: Limits {
        archive_bytes: 3 * 1024 * 1024 * 1024,
        entries: 20_000,
        total_bytes: 3 * 1024 * 1024 * 1024,
        file_bytes: 1024 * 1024 * 1024,
        ratio: release::LIMITS.ratio,
    },
    metadata_bytes: 16 * 1024 * 1024,
    zip64: false,
};
/// D133: an archive this platform wrote. Free disk space and the backup time limit bound its
/// size; the entry count bounds the memory an index takes.
pub(crate) const OWN: Bounds = Bounds {
    limits: Limits {
        archive_bytes: 1 << 44,
        entries: 200_000,
        total_bytes: 1 << 44,
        // The largest file an app can write (D121).
        file_bytes: 64 * 1024 * 1024 * 1024,
        ratio: release::LIMITS.ratio,
    },
    metadata_bytes: 64 * 1024 * 1024,
    zip64: true,
};
pub(super) const ARCHIVE_BYTES: u64 = UPLOADED.limits.archive_bytes;
pub(crate) const VARIABLE_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const BLOCK: u64 = 4096;
pub(crate) const FORMAT_VERSION: u32 = 3;

pub(crate) fn valid_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| {
        id.get_version_num() == 4
            && id.get_variant() == uuid::Variant::RFC4122
            && id.to_string() == value
    })
}

/// The archive metadata (`backup.json`): the binding, provenance, selection and per-file
/// digests of one archive. The archive is the app's release and configuration, and optionally
/// its variables and its native data with the managed identity that belongs to it; one format
/// serves a same-app restore and a new-app import.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Metadata {
    pub format_version: u32,
    pub app_uuid: Option<String>,
    pub app_id: String,
    pub release: String,
    pub trigger: String,
    pub captured_at: String,
    pub pocketbase: String,
    pub files: BTreeMap<String, String>,
    /// `variables.json` is in the archive.
    pub variables: bool,
    /// `pb_data/` and `identity.json` are in the archive.
    pub data: bool,
    /// App settings (`PLATFORM_*`) at capture time, exactly as stored.
    pub platform_settings: BTreeMap<String, String>,
    /// Per-app backup settings written by earlier archives. Accepted and ignored: backup
    /// policy lives on the host (D83), so no archive can reinstate it. Never written.
    #[serde(default, skip_serializing)]
    #[allow(dead_code)]
    pub backup_settings: Option<serde::de::IgnoredAny>,
    /// The release note of the archived release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
}

/// One variable of `variables.json`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchivedVariable {
    pub name: String,
    pub value: String,
    pub secret: bool,
}

impl Drop for ArchivedVariable {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

pub(crate) fn parse_variables(bytes: &[u8]) -> Result<Vec<ArchivedVariable>, ApiError> {
    serde_json::from_slice(bytes).map_err(|_| invalid("invalid variables payload"))
}

/// The exact entry-name rules of an archive. Written and read by the platform only, but
/// validated on both sides as if it came from outside: `pb_data/…` is a portable path,
/// `release/…` obeys the D7 release path rules, and `backup.json`, `identity.json` and `variables.json` are
/// the allowed root files.
pub(crate) fn path(raw: &[u8]) -> Result<(String, bool), ArchiveError> {
    if let Some(relative) = raw.strip_prefix(b"release/").filter(|s| !s.is_empty()) {
        let (name, directory) = release::check_path(relative)?;
        if relative.strip_suffix(b"/").unwrap_or(relative) != name.as_bytes() {
            return Err(release::invalid("archive paths must be NFC", Some(&name)));
        }
        return Ok((format!("{RELEASE}/{name}"), directory));
    }
    let (name, directory) = release::portable_path(raw)?;
    if raw.strip_suffix(b"/").unwrap_or(raw) != name.as_bytes() {
        return Err(release::invalid("archive paths must be NFC", Some(&name)));
    }
    let known = match name.split_once('/') {
        Some((NATIVE_DATA, _)) => true,
        _ => match name.as_str() {
            NATIVE_DATA | RELEASE => directory,
            BACKUP_METADATA_FILE | VARIABLES | IDENTITY => !directory,
            _ => false,
        },
    };
    if !known {
        return Err(release::invalid("unexpected archive entry", Some(&name)));
    }
    Ok((name, directory))
}

fn archive_issue(err: ArchiveError) -> ApiError {
    match err {
        ArchiveError::TooLarge(message) => limit(message),
        ArchiveError::Timeout => invalid("the archive operation exceeded its 300 s deadline"),
        _ => archive_error(err),
    }
}

pub(crate) fn check_deadline(deadline: Instant) -> Result<(), ApiError> {
    if Instant::now() >= deadline {
        return Err(archive_issue(ArchiveError::Timeout));
    }
    Ok(())
}

fn io<T>(res: io::Result<T>) -> Result<T, ApiError> {
    res.map_err(io_error)
}

pub(crate) fn new_file(path: &Path) -> Result<File, ApiError> {
    io(OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path))
}

pub(crate) fn read_file(path: &Path) -> Result<File, ApiError> {
    io(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path))
}

pub(super) fn staged_size(root: &Path) -> Result<u64, ApiError> {
    let mut total = 0u64;
    for entry in io(fs::read_dir(root))? {
        let entry = io(entry)?;
        let meta = io(fs::symlink_metadata(entry.path()))?;
        if meta.is_dir() {
            total = total.saturating_add(staged_size(&entry.path())?);
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else {
            return Err(invalid("unexpected file type in the staged app"));
        }
    }
    Ok(total)
}

pub(crate) fn sync_dir(path: &Path) -> Result<(), ApiError> {
    io(File::open(path).and_then(|dir| dir.sync_all()))
}

pub(super) fn write_bytes(
    p: &Platform,
    writer: &mut impl Write,
    bytes: &[u8],
) -> Result<(), ApiError> {
    p.check_physical_space((bytes.len() as u64).next_multiple_of(BLOCK))?;
    io(writer.write_all(bytes))
}

pub(crate) fn transfer(
    p: &Platform,
    mut reader: impl Read,
    mut out: impl Write,
    expected: u64,
    deadline: Instant,
    zipped: bool,
    release_file: bool,
) -> Result<String, ApiError> {
    let mut bytes = [0u8; 64 * 1024];
    let mut written = 0;
    let mut hash = Sha256::new();
    loop {
        check_deadline(deadline)?;
        let n = reader.read(&mut bytes).map_err(|e| {
            if zipped {
                invalid("a ZIP entry failed decompression or checksum validation")
            } else {
                io_error(e)
            }
        })?;
        if n == 0 {
            break;
        }
        if release_file && written == 0 && release::is_binary(&bytes[..n]) {
            return Err(invalid("native release executables are not allowed"));
        }
        written += n as u64;
        if written > expected {
            return Err(invalid("a file exceeded its declared size"));
        }
        hash.update(&bytes[..n]);
        write_bytes(p, &mut out, &bytes[..n])?;
    }
    if written != expected {
        return Err(invalid("a file did not match its declared size"));
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) struct SnapshotEntry {
    pub(crate) name: String,
    pub(crate) source: PathBuf,
    pub(crate) size: Option<u64>,
}

pub(crate) fn list_tree(
    source: &Path,
    entries: &mut Vec<SnapshotEntry>,
    name: String,
    deadline: Instant,
) -> Result<(), ApiError> {
    check_deadline(deadline)?;
    // Room for `backup.json`, `variables.json` and `identity.json`.
    if entries.len() >= OWN.limits.entries - 3 {
        return Err(limit(format!(
            "it has more than {} files and folders",
            OWN.limits.entries - 3
        )));
    }
    let meta = io(fs::symlink_metadata(source))?;
    let size = if meta.is_dir() {
        None
    } else if meta.is_file() && meta.nlink() == 1 {
        if meta.len() > OWN.limits.file_bytes {
            return Err(limit("a file exceeds 64 GiB"));
        }
        Some(meta.len())
    } else {
        return Err(invalid("the snapshot contains a link or a special file"));
    };
    let archive_name = if size.is_none() {
        format!("{name}/")
    } else {
        name.clone()
    };
    path(archive_name.as_bytes()).map_err(archive_issue)?;
    entries.push(SnapshotEntry {
        name: name.clone(),
        source: source.into(),
        size,
    });
    if size.is_none() {
        for entry in io(fs::read_dir(source))? {
            let entry = io(entry)?;
            let child = entry.file_name();
            let child = child
                .to_str()
                .ok_or_else(|| invalid("a snapshot path is not UTF-8"))?;
            list_tree(&entry.path(), entries, format!("{name}/{child}"), deadline)?;
        }
    }
    Ok(())
}

pub(crate) struct ZipSource {
    reader: BufReader<File>,
    index_floor: Rc<Cell<Option<u64>>>,
}

impl Read for ZipSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(floor) = self.index_floor.get() {
            let start = self.reader.stream_position()?;
            if start < floor {
                let prefix = (floor - start).min(buf.len() as u64) as usize;
                if prefix == buf.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "outside ZIP index",
                    ));
                }
                self.reader.seek(SeekFrom::Start(floor))?;
                buf[..prefix].fill(0);
                return self.reader.read(&mut buf[prefix..]).map(|n| prefix + n);
            }
        }
        self.reader.read(buf)
    }
}

impl Seek for ZipSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.reader.seek(pos)
    }
}

/// The entry count, index length and index offset of a ZIP64 end record. `locator` is where its
/// 20-byte locator starts, straight before the ordinary end record; `None` when there is none.
fn zip64_end(
    reader: &mut (impl Read + Seek),
    locator: u64,
) -> Result<Option<(u64, u64, u64, u64)>, ApiError> {
    const LOCATOR: usize = 20;
    const RECORD: usize = 56;
    let Some(start) = locator.checked_sub(RECORD as u64) else {
        return Ok(None);
    };
    let mut bytes = [0; RECORD + LOCATOR];
    io(reader.seek(SeekFrom::Start(start)))?;
    io(reader.read_exact(&mut bytes))?;
    let (record, locator) = bytes.split_at(RECORD);
    if !locator.starts_with(b"PK\x06\x07") {
        return Ok(None);
    }
    let u64_at = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    // One disk, and one record of the plain size directly in front of its locator.
    if !record.starts_with(b"PK\x06\x06")
        || u64_at(record, 4) != RECORD as u64 - 12
        || record[16..24] != [0; 8]
        || record[24..32] != record[32..40]
        || locator[4..8] != [0; 4]
        || u64_at(locator, 8) != start
        || locator[16..20] != [1, 0, 0, 0]
    {
        return Err(invalid("invalid ZIP64 end record"));
    }
    Ok(Some((
        u64_at(record, 32),
        u64_at(record, 40),
        u64_at(record, 48),
        start,
    )))
}

// Bound ZIP metadata before the ZIP library allocates its central index: a single-disk ZIP,
// with ZIP64 records only in an archive this platform wrote (D133).
pub(crate) fn open_zip(
    archive: &Path,
    deadline: Instant,
    bounds: &Bounds,
) -> Result<(ZipArchive<ZipSource>, BufReader<File>), ApiError> {
    let mut reader = BufReader::new(read_file(archive)?);
    let size = io(reader.get_ref().metadata())?.len();
    if size > bounds.limits.archive_bytes {
        return Err(limit("the portable ZIP exceeds its size limit"));
    }
    let tail_size = size.min(22 + u16::MAX as u64);
    let mut tail = vec![0; tail_size as usize];
    io(reader.seek(SeekFrom::Start(size - tail_size)))?;
    io(reader.read_exact(&mut tail))?;
    let footer = tail.windows(4).enumerate().rev().find_map(|(i, marker)| {
        let bytes = tail.get(i..i + 22)?;
        let comment = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        (marker == b"PK\x05\x06" && i + 22 + comment as usize == tail.len()).then_some((i, bytes))
    });
    let (start, footer) = footer.ok_or_else(|| invalid("ZIP end record is missing"))?;
    let mut n = u16::from_le_bytes(footer[10..12].try_into().unwrap()) as u64;
    let mut length = u32::from_le_bytes(footer[12..16].try_into().unwrap()) as u64;
    let mut offset = u32::from_le_bytes(footer[16..20].try_into().unwrap()) as u64;
    let mut index_end = size - tail_size + start as u64;
    if bounds.zip64
        && let Some(at) = index_end.checked_sub(20)
        && let Some((n64, length64, offset64, record)) = zip64_end(&mut reader, at)?
    {
        // The short record holds the same number, or all ones to point at the long one.
        let agrees = |short: u64, long: u64, ones: u64| short == long || short == ones;
        if !agrees(n, n64, u16::MAX as u64)
            || !agrees(length, length64, u32::MAX as u64)
            || !agrees(offset, offset64, u32::MAX as u64)
        {
            return Err(invalid("the ZIP end records disagree"));
        }
        (n, length, offset, index_end) = (n64, length64, offset64, record);
    }
    if n > bounds.limits.entries as u64 || length > 2 * bounds.metadata_bytes {
        return Err(limit(
            "ZIP central directory exceeds its size or entry limit",
        ));
    }
    if footer[4..8] != [0; 4]
        || footer[8..10] != footer[10..12]
        || offset.checked_add(length) != Some(index_end)
    {
        return Err(invalid("expected a single-disk ZIP with standard offsets"));
    }
    if tail[start + 22..].windows(4).any(|w| w == b"PK\x05\x06") {
        return Err(invalid("ambiguous ZIP comment"));
    }
    // A single bounded index also prevents a fallback search through file contents.
    io(reader.seek(SeekFrom::Start(offset)))?;
    let mut central = vec![0; length as usize];
    io(reader.read_exact(&mut central))?;
    if central.windows(4).any(|w| w == b"PK\x05\x06")
        || central
            .get(central.len().saturating_sub(20)..)
            .is_some_and(|b| b.starts_with(b"PK\x06\x07"))
    {
        return Err(invalid("ambiguous or ZIP64 directory"));
    }
    let mut index = central.as_slice();
    for _ in 0..n {
        check_deadline(deadline)?;
        let fixed = index
            .get(..46)
            .filter(|b| b.starts_with(b"PK\x01\x02"))
            .ok_or_else(|| invalid("invalid ZIP central directory"))?;
        let name = u16::from_le_bytes(fixed[28..30].try_into().unwrap()) as usize;
        let extra = u16::from_le_bytes(fixed[30..32].try_into().unwrap()) as usize;
        let comment = u16::from_le_bytes(fixed[32..34].try_into().unwrap()) as usize;
        if name > release::MAX_PATH + RELEASE.len() + 1 {
            return Err(invalid("invalid ZIP central directory entry name length"));
        }
        index = index
            .get(46 + name + extra + comment..)
            .ok_or_else(|| invalid("invalid ZIP central directory entry size"))?;
    }
    if !index.is_empty() {
        return Err(invalid(
            "ZIP central directory does not match its declared size",
        ));
    }
    drop(central);
    let index_floor = Rc::new(Cell::new(Some(offset)));
    let zip = ZipArchive::new(ZipSource {
        reader: BufReader::new(read_file(archive)?),
        index_floor: index_floor.clone(),
    })
    .map_err(|_| invalid("not a readable single-disk ZIP"))?;
    index_floor.set(None);
    if zip.central_directory_start() != offset || zip.offset() != 0 {
        return Err(invalid("ambiguous ZIP central directory"));
    }
    Ok((zip, reader))
}

/// An archive that passed every check the platform makes before anything is written:
/// the entry rules, the metadata and its
/// per-file digests of the small files, and the release. Restore and import both start here.
pub(crate) struct Opened {
    pub zip: ZipArchive<ZipSource>,
    pub plan: release::ZipEntries,
    pub metadata: Metadata,
    pub manifest: release::Manifest,
    pub variables: Vec<ArchivedVariable>,
    /// The managed identity exactly as captured (see `delegated::ArchivedIdentity`).
    pub identity: Option<Zeroizing<Vec<u8>>>,
}

pub(crate) fn read_small(
    zip: &mut ZipArchive<ZipSource>,
    entry: &release::Entry,
    max: u64,
) -> Result<Vec<u8>, ApiError> {
    if entry.size > max {
        return Err(limit("an archive metadata file exceeds its limit"));
    }
    let mut bytes = Vec::new();
    zip.by_index(entry.index)
        .map_err(|_| invalid("unreadable ZIP entry"))?
        .take(entry.size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid("a ZIP entry failed checksum validation"))?;
    if bytes.len() as u64 != entry.size {
        return Err(invalid("a file did not match its declared size"));
    }
    Ok(bytes)
}

pub(crate) fn open(archive: &Path, deadline: Instant, bounds: &Bounds) -> Result<Opened, ApiError> {
    let (mut zip, headers) = open_zip(archive, deadline, bounds)?;
    let limits = &bounds.limits;
    let plan = release::inspect_entries(&mut zip, headers, limits, limits.entries, |raw| {
        if Instant::now() >= deadline {
            return Err(ArchiveError::Timeout);
        }
        path(raw)
    })
    .map_err(archive_issue)?;
    let entry = |name: &str| {
        plan.files
            .iter()
            .find(|entry| entry.path == name)
            .ok_or_else(|| invalid(format!("missing {name}")))
    };
    let metadata_bytes = read_small(
        &mut zip,
        entry(BACKUP_METADATA_FILE)?,
        bounds.metadata_bytes,
    )?;
    let metadata: Metadata =
        serde_json::from_slice(&metadata_bytes).map_err(|_| invalid("invalid archive metadata"))?;
    match (metadata.format_version, metadata.app_uuid.as_deref()) {
        (2, None) => {}
        (FORMAT_VERSION, Some(uuid)) if valid_uuid(uuid) => {}
        _ => {
            return Err(invalid(
                "unsupported archive format or invalid application UUID",
            ));
        }
    }
    // D84: the archive runs on exactly the runtime it was captured with, which this image
    // must bundle; nothing is moved to another version on the way in.
    if !crate::runtime::is_supported(&metadata.pocketbase) {
        return Err(archive_error(ArchiveError::Runtime {
            required: metadata.pocketbase.chars().take(64).collect(),
            available: crate::runtime::supported().join(", "),
        }));
    }
    let has = |name: &str| plan.files.iter().any(|f| f.path == name);
    let has_data = plan.files.iter().any(|f| f.path.starts_with("pb_data/"))
        || plan.directories.iter().any(|d| d.starts_with(NATIVE_DATA));
    if metadata.data {
        entry("pb_data/data.db")?;
    } else if has_data {
        return Err(super::integrity_failed());
    }
    // The identity belongs to the data: neither can travel without the other.
    if has(IDENTITY) && !metadata.data {
        return Err(super::integrity_failed());
    }
    if metadata.files.len() + 1 != plan.files.len()
        || metadata.files.contains_key(BACKUP_METADATA_FILE)
        || metadata.variables != has(VARIABLES)
    {
        return Err(super::integrity_failed());
    }
    let manifest_name = format!("{RELEASE}/{MANIFEST_FILE}");
    let manifest_bytes = read_small(&mut zip, entry(&manifest_name)?, 64 * 1024)?;
    let manifest = release::parse_manifest(&manifest_bytes, &[metadata.pocketbase.as_str()])
        .map_err(archive_error)?;
    if metadata.files.get(crate::custom::ARCHIVED) != manifest.runtime.as_ref().map(|a| &a.sha256) {
        return Err(invalid(
            "runtime digest differs from the release declaration",
        ));
    }
    if manifest.version != metadata.release {
        return Err(super::integrity_failed());
    }
    release::validate_icon(&manifest, |icon| {
        entry(&format!("{RELEASE}/{icon}")).ok().map(|f| f.size)
    })
    .map_err(archive_error)?;
    let mut small = |name: &str, max: u64| -> Result<Zeroizing<Vec<u8>>, ApiError> {
        let bytes = Zeroizing::new(read_small(&mut zip, entry(name)?, max)?);
        let digest = format!("{:x}", Sha256::digest(&*bytes));
        if metadata.files.get(name) != Some(&digest) {
            return Err(super::integrity_failed());
        }
        Ok(bytes)
    };
    let variables = if metadata.variables {
        parse_variables(&small(VARIABLES, VARIABLE_BYTES)?)?
    } else {
        Vec::new()
    };
    let identity = if has(IDENTITY) {
        Some(small(IDENTITY, 64 * 1024)?)
    } else {
        None
    };
    let release_files: Vec<_> = plan
        .files
        .iter()
        .filter(|f| f.path.starts_with("release/"))
        .collect();
    if release_files.len() > release::LIMITS.entries
        || release_files.iter().map(|f| f.size).sum::<u64>() > release::LIMITS.total_bytes
        || release_files
            .iter()
            .any(|f| f.size > release::LIMITS.file_bytes)
    {
        return Err(limit("the release exceeds the release archive limits"));
    }
    Ok(Opened {
        zip,
        plan,
        metadata,
        manifest,
        variables,
        identity,
    })
}

pub(crate) fn make_dirs(
    p: &Platform,
    path: &Path,
    root: &Path,
    dirs: &mut BTreeSet<PathBuf>,
) -> Result<(), ApiError> {
    if path == root || dirs.contains(path) {
        return Ok(());
    }
    make_dirs(p, path.parent().expect("staged parent"), root, dirs)?;
    p.check_physical_space(BLOCK)?;
    io(fs::create_dir(path))?;
    dirs.insert(path.into());
    Ok(())
}

/// What one pass over an archive's files produced: the SHA-256 of every entry as it was read
/// from the ZIP. Each one has already been compared to the digest captured in
/// `backup.json` before it was accepted.
pub(crate) type Digests = BTreeMap<String, String>;

/// Read every file of the archive once, in order, comparing its SHA-256 to the captured
/// digest. `dest` names where an entry is written (below `root`); `None` reads and verifies
/// it without writing. The archive's own `backup.json`, `variables.json` and `identity.json`
/// were handled by [`open`] and are skipped. A mismatch, a truncated or altered ciphertext
/// chunk, or a size that differs from the declaration fails the whole pass.
pub(crate) fn copy_entries(
    p: &Platform,
    opened: &mut Opened,
    root: &Path,
    dirs: &mut BTreeSet<PathBuf>,
    deadline: Instant,
    dest: impl Fn(&str) -> Option<PathBuf>,
    mode: impl Fn(&str) -> u32,
) -> Result<Digests, ApiError> {
    for dir in &opened.plan.directories {
        check_deadline(deadline)?;
        if let Some(target) = dest(dir) {
            p.check_physical_space(BLOCK)?;
            make_dirs(p, &target, root, dirs)?;
        }
    }
    let mut digests = Digests::new();
    let mut written = false;
    for file in &opened.plan.files {
        if [BACKUP_METADATA_FILE, VARIABLES, IDENTITY].contains(&file.path.as_str()) {
            continue;
        }
        check_deadline(deadline)?;
        p.check_physical_space(BLOCK)?;
        let reader = opened
            .zip
            .by_index(file.index)
            .map_err(|_| invalid("unreadable ZIP entry"))?;
        let release_file =
            file.path.starts_with("release/") && file.path != crate::custom::ARCHIVED;
        let digest = match dest(&file.path) {
            Some(target) => {
                make_dirs(p, target.parent().expect("staged parent"), root, dirs)?;
                let mut out = new_file(&target)?;
                let digest =
                    transfer(p, reader, &mut out, file.size, deadline, true, release_file)?;
                if opened.metadata.files.get(&file.path) != Some(&digest) {
                    return Err(super::integrity_failed());
                }
                io(out.set_permissions(fs::Permissions::from_mode(mode(&file.path))))?;
                written = true;
                digest
            }
            None => {
                let digest = transfer(
                    p,
                    reader,
                    io::sink(),
                    file.size,
                    deadline,
                    true,
                    release_file,
                )?;
                if opened.metadata.files.get(&file.path) != Some(&digest) {
                    return Err(super::integrity_failed());
                }
                digest
            }
        };
        digests.insert(file.path.clone(), digest);
    }
    if written {
        // One flush of the filesystem, not one per file: an app can hold 100,000 small files,
        // and waiting for the disk after each would outlast the restore's time limit (D133).
        let root = io(File::open(root))?;
        if unsafe { libc::syncfs(root.as_raw_fd()) } < 0 {
            return Err(io_error(io::Error::last_os_error()));
        }
    }
    Ok(digests)
}

pub(super) struct Unpacked {
    pub metadata: Metadata,
    pub release: crate::db::ReleaseRow,
    pub variables: Vec<ArchivedVariable>,
    pub identity: Option<Zeroizing<Vec<u8>>>,
}

/// Import: lay the archive out as a new app tree under `app` (`pb_data`, `releases/<v>`,
/// empty `logs` and `tmp`). Release files are sealed read-only; the data is written exactly
/// as captured.
pub(super) fn unpack(
    p: &Platform,
    archive: &Path,
    bounds: &Bounds,
    app: &Path,
    data: Option<bool>,
    variables: Option<bool>,
    deadline: Instant,
) -> Result<Unpacked, ApiError> {
    let mut opened = open(archive, deadline, bounds)?;
    let data = data.unwrap_or(opened.metadata.data);
    let variables = variables.unwrap_or(opened.metadata.variables);
    if data && !opened.metadata.data || variables && !opened.metadata.variables {
        return Err(invalid("requested component is absent from the archive"));
    }
    if !data {
        opened.identity = None;
    }
    if !variables {
        opened.variables.clear();
    }
    opened.metadata.data = data;
    let version = opened.manifest.version.clone();
    let release_root = app.join("releases").join(&version);
    let _space = p.reserve_space(opened.plan.total + (opened.plan.nodes as u64 + 8) * BLOCK)?;
    let mut dirs = BTreeSet::new();
    for root in [
        app.join(NATIVE_DATA),
        app.join("logs"),
        app.join("tmp"),
        release_root.clone(),
    ] {
        make_dirs(p, &root, app, &mut dirs)?;
    }
    for dir in release::NATIVE_DIRS {
        make_dirs(p, &release_root.join(dir), app, &mut dirs)?;
    }
    let destination = |name: &str| {
        if !data && (name == NATIVE_DATA || name.starts_with("pb_data/")) {
            return None;
        }
        Some(if let Some(name) = name.strip_prefix("release/") {
            release_root.join(name)
        } else if name == RELEASE {
            release_root.clone()
        } else {
            app.join(name)
        })
    };
    let digests = copy_entries(
        p,
        &mut opened,
        app,
        &mut dirs,
        deadline,
        destination,
        |name| {
            if name == crate::custom::ARCHIVED {
                0o400
            } else if name.starts_with("release/") {
                0o444
            } else {
                0o600
            }
        },
    )?;
    crate::custom::validate_tree(&release_root, &opened.manifest)
        .map_err(|_| invalid("invalid custom runtime"))?;
    for dir in dirs.iter().rev() {
        if dir.starts_with(&release_root) {
            io(release::seal_root(dir))?;
        } else {
            sync_dir(dir)?;
        }
    }
    sync_dir(app)?;
    let release = release_row(&opened, &digests)?;
    Ok(Unpacked {
        release,
        metadata: opened.metadata,
        variables: opened.variables,
        identity: opened.identity,
    })
}

/// D80: the release row an archive carries, built from one verified pass over its files — the
/// D8 content hash of `release/`, its size, the manifest `open` already parsed and the
/// archive's release note. An import publishes it for the new app; a restore re-publishes it
/// when the app's own stored copy of the release is missing or damaged.
pub(crate) fn release_row(
    opened: &Opened,
    digests: &Digests,
) -> Result<crate::db::ReleaseRow, ApiError> {
    let release_bytes: u64 = opened
        .plan
        .files
        .iter()
        .filter(|f| f.path.starts_with("release/"))
        .map(|f| f.size)
        .sum();
    let mut lines = BTreeMap::new();
    for (name, digest) in digests {
        if let Some(relative) = name.strip_prefix("release/") {
            lines.insert(relative.to_string(), format!("{digest}  {relative}\n"));
        }
    }
    Ok(crate::db::ReleaseRow {
        version: opened.manifest.version.clone(),
        content_hash: release::hash_lines(lines.values()),
        size_bytes: release_bytes as i64,
        manifest: serde_json::to_string(&opened.manifest)
            .map_err(|_| invalid("cannot encode the release manifest"))?,
        uploaded_at: crate::db::now_string(),
        // Re-validated with the same rule as an upload; an archive cannot import a note the
        // API would have refused.
        notes: release::clean_notes(opened.metadata.release_notes.as_deref()).map_err(invalid)?,
        activated_at: None,
    })
}

/// A staged PocketBase database must be a consistent SQLite file. The check opens it
/// read-only and immutable: it can neither replay a WAL nor write a journal, so the staged
/// bytes stay exactly the captured ones.
pub(crate) fn check_data_db(
    p: &Platform,
    staged_data: &Path,
    owner: Option<u32>,
) -> Result<(), ApiError> {
    // D91: with per-app identities the check runs in a child as `owner` (the app's own
    // identity, or the reserved scratch identity of an import that has none yet), so a hostile
    // database is parsed without the gateway's capabilities. Without identities there is no
    // unprivileged identity to use and the gateway checks it itself.
    let verdict = match owner.filter(|_| p.isolation.identities) {
        Some(id) => {
            crate::isolation::gate_path(&p.paths.apps, staged_data, id)
                .and_then(|()| crate::isolation::own_tree(staged_data, id))
                .map_err(|e| ApiError::internal("data check staging", e))?;
            let gateway =
                std::env::current_exe().map_err(|e| ApiError::internal("data check", e))?;
            crate::native_logs::Reader::new(
                Some(id),
                staged_data,
                &p.paths.launcher,
                &gateway,
                p.isolation.landlock,
            )
            .ok_or_else(|| ApiError::internal("data check", "no identity"))?
            .integrity()
        }
        None => crate::native_logs::data_db_verdict(staged_data),
    };
    verdict.map_err(invalid)
}
