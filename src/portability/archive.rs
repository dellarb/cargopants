//! The D17 ZIP layout and bounded, checked transfers on the data mount.

use super::{invalid, io_error, limit};
use crate::{
    activation::archive_error,
    error::ApiError,
    naming::{BACKUP_METADATA_FILE, MANIFEST_FILE},
    platform::{POCKETBASE_VERSION, Platform},
    release::{self, ArchiveError, Limits},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};
use zeroize::Zeroize;
use zip::ZipArchive;

/// D80: the optional plaintext variables of an archive (a JSON array of [`ArchivedVariable`]).
pub(crate) const VARIABLES: &str = "variables.json";
pub(crate) const NATIVE_DATA: &str = "pb_data";
pub(crate) const RELEASE: &str = "release";
const LIMITS: Limits = Limits {
    archive_bytes: u32::MAX as u64 - 1,
    entries: 20_000,
    total_bytes: u32::MAX as u64 - 1,
    file_bytes: 1024 * 1024 * 1024,
    ratio: release::LIMITS.ratio,
};
pub(super) const ARCHIVE_BYTES: u64 = LIMITS.archive_bytes;
/// D59: the backup archive bound. A backup is written and read by the same rules as an
/// export ZIP (single-disk, stored/deflated, digest-verified), with a bound that keeps it
/// below the ZIP64 threshold the reader refuses.
pub(crate) const BACKUP_LIMITS: Limits = Limits {
    archive_bytes: 3 * 1024 * 1024 * 1024,
    entries: 20_000,
    total_bytes: 3 * 1024 * 1024 * 1024,
    file_bytes: 1024 * 1024 * 1024,
    ratio: release::LIMITS.ratio,
};
pub(crate) const VARIABLE_BYTES: u64 = 4 * 1024 * 1024;
const METADATA_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const BLOCK: u64 = 4096;

/// The archive metadata (`backup.json`): the binding, provenance, lenses and per-file
/// digests of one archive. The archive is the app's release, its settings, and optionally its
/// variables and its native data; one format serves a same-app restore and a new-app import.
/// Fields after `files` are optional so an archive written before D80 still restores.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Metadata {
    pub format_version: u32,
    pub app_id: String,
    pub release: String,
    pub trigger: String,
    pub captured_at: String,
    pub pocketbase: String,
    pub files: BTreeMap<String, String>,
    /// `variables.json` is in the archive.
    #[serde(default)]
    pub variables: bool,
    /// `pb_data/` is in the archive. Archives before D80 always carry it.
    #[serde(default = "yes")]
    pub data: bool,
    /// App settings (`PLATFORM_*`) at capture time; read only by an import.
    #[serde(default)]
    pub platform_settings: BTreeMap<String, String>,
    /// The release note of the archived release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
}

fn yes() -> bool {
    true
}

/// One variable of `variables.json`, stored in plaintext (D80).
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
/// `release/…` obeys the D7 release path rules, and `backup.json` and `variables.json` are
/// the two root files.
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
            BACKUP_METADATA_FILE | VARIABLES => !directory,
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
    if entries.len() >= LIMITS.entries - 2 {
        return Err(limit("too many archive entries"));
    }
    let meta = io(fs::symlink_metadata(source))?;
    let size = if meta.is_dir() {
        None
    } else if meta.is_file() && meta.nlink() == 1 {
        if meta.len() > LIMITS.file_bytes {
            return Err(limit("a snapshot file exceeds 1 GiB"));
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

/// Copy `data` (the app's stopped `pb_data`) to `<stage>/pb_data` with the archive's bounds,
/// so it can be made portable (D80) without touching the live tree. The caller owns `stage`.
pub(crate) fn copy_data(
    p: &Platform,
    data: &Path,
    stage: &Path,
    deadline: Instant,
) -> Result<(), ApiError> {
    let mut entries = Vec::new();
    list_tree(data, &mut entries, NATIVE_DATA.into(), deadline)?;
    let total: u64 = entries.iter().filter_map(|e| e.size).sum();
    if total > BACKUP_LIMITS.total_bytes {
        return Err(limit("the app data exceeds the archive size limit"));
    }
    let _space = p.reserve_space(total + (entries.len() as u64) * BLOCK)?;
    for entry in entries {
        let target = stage.join(&entry.name);
        check_deadline(deadline)?;
        p.check_physical_space(BLOCK)?;
        if let Some(size) = entry.size {
            transfer(
                p,
                read_file(&entry.source)?,
                new_file(&target)?,
                size,
                deadline,
                false,
                false,
            )?;
        } else {
            io(fs::create_dir(target))?;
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

// Bound ZIP metadata before the ZIP library allocates its central index. D17 uses
// single-disk ZIP with standard (32-bit) offsets.
pub(crate) fn open_zip(
    archive: &Path,
    deadline: Instant,
) -> Result<(ZipArchive<ZipSource>, BufReader<File>), ApiError> {
    let mut reader = BufReader::new(io(File::open(archive))?);
    let size = io(reader.get_ref().metadata())?.len();
    if size > ARCHIVE_BYTES {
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
    let n = u16::from_le_bytes(footer[10..12].try_into().unwrap());
    let length = u32::from_le_bytes(footer[12..16].try_into().unwrap()) as u64;
    let offset = u32::from_le_bytes(footer[16..20].try_into().unwrap()) as u64;
    if n as usize > LIMITS.entries || length > 2 * METADATA_BYTES {
        return Err(limit(
            "ZIP central directory exceeds its size or entry limit",
        ));
    }
    if footer[4..8] != [0; 4]
        || footer[8..10] != footer[10..12]
        || offset + length != size - tail_size + start as u64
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
        reader: BufReader::new(io(File::open(archive))?),
        index_floor: index_floor.clone(),
    })
    .map_err(|_| invalid("not a readable single-disk ZIP"))?;
    index_floor.set(None);
    if zip.central_directory_start() != offset || zip.offset() != 0 {
        return Err(invalid("ambiguous ZIP central directory"));
    }
    Ok((zip, reader))
}

pub(super) struct Unpacked {
    pub metadata: Metadata,
    pub release: crate::db::ReleaseRow,
    pub variables: Vec<ArchivedVariable>,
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
        .map_err(|_| invalid("corrupt ZIP entry"))?;
    if bytes.len() as u64 != entry.size {
        return Err(invalid("a file did not match its declared size"));
    }
    Ok(bytes)
}

fn make_dirs(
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

pub(super) fn unpack(
    p: &Platform,
    archive: &Path,
    app: &Path,
    deadline: Instant,
) -> Result<Unpacked, ApiError> {
    let (mut zip, headers) = open_zip(archive, deadline)?;
    let plan = release::inspect_entries(&mut zip, headers, &LIMITS, LIMITS.entries, |raw| {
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
    let metadata_bytes = read_small(&mut zip, entry(BACKUP_METADATA_FILE)?, METADATA_BYTES)?;
    let metadata: Metadata =
        serde_json::from_slice(&metadata_bytes).map_err(|_| invalid("invalid archive metadata"))?;
    if metadata.format_version != 1 {
        return Err(invalid("unsupported archive format version"));
    }
    let bundled = POCKETBASE_VERSION;
    if metadata.pocketbase != bundled {
        return Err(archive_error(ArchiveError::Runtime {
            required: metadata.pocketbase.chars().take(64).collect(),
            available: bundled.into(),
        }));
    }
    if metadata.data {
        entry("pb_data/data.db")?;
    } else if plan.files.iter().any(|f| f.path.starts_with("pb_data/"))
        || plan.directories.iter().any(|d| d.starts_with("pb_data"))
    {
        return Err(super::integrity_failed());
    }
    let manifest_name = format!("{RELEASE}/{MANIFEST_FILE}");
    let manifest_bytes = read_small(&mut zip, entry(&manifest_name)?, 64 * 1024)?;
    let manifest = release::parse_manifest(&manifest_bytes, bundled).map_err(archive_error)?;
    if manifest.version != metadata.release {
        return Err(super::integrity_failed());
    }
    release::validate_icon(&manifest, |icon| {
        entry(&format!("{RELEASE}/{icon}")).ok().map(|f| f.size)
    })
    .map_err(archive_error)?;
    if metadata.files.len() + 1 != plan.files.len()
        || metadata.files.contains_key(BACKUP_METADATA_FILE)
        || metadata.variables != plan.files.iter().any(|f| f.path == VARIABLES)
    {
        return Err(super::integrity_failed());
    }
    let variables = if metadata.variables {
        let bytes = read_small(&mut zip, entry(VARIABLES)?, VARIABLE_BYTES)?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if metadata.files.get(VARIABLES) != Some(&digest) {
            return Err(super::integrity_failed());
        }
        parse_variables(&bytes)?
    } else {
        Vec::new()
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
    let release_root = app.join("releases").join(&manifest.version);
    let _space = p.reserve_space(plan.total + (plan.nodes as u64 + 8) * BLOCK)?;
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
        if let Some(name) = name.strip_prefix("release/") {
            release_root.join(name)
        } else if name == RELEASE {
            release_root.clone()
        } else {
            app.join(name)
        }
    };
    for dir in &plan.directories {
        check_deadline(deadline)?;
        p.check_physical_space(BLOCK)?;
        make_dirs(p, &destination(dir), app, &mut dirs)?;
    }
    let mut release_bytes = 0;
    let mut lines = BTreeMap::new();
    for file in &plan.files {
        if [BACKUP_METADATA_FILE, VARIABLES].contains(&file.path.as_str()) {
            continue;
        }
        check_deadline(deadline)?;
        p.check_physical_space(BLOCK)?;
        let target = destination(&file.path);
        make_dirs(p, target.parent().expect("staged parent"), app, &mut dirs)?;
        let reader = zip
            .by_index(file.index)
            .map_err(|_| invalid("unreadable ZIP entry"))?;
        let mut out = new_file(&target)?;
        let relative = file.path.strip_prefix("release/");
        let digest = transfer(
            p,
            reader,
            &mut out,
            file.size,
            deadline,
            true,
            relative.is_some(),
        )?;
        if metadata.files.get(&file.path) != Some(&digest) {
            return Err(super::integrity_failed());
        }
        if let Some(relative) = relative {
            io(out.set_permissions(fs::Permissions::from_mode(0o444)))?;
            release_bytes += file.size;
            lines.insert(relative, format!("{digest}  {relative}\n"));
        }
        io(out.sync_all())?;
    }
    for dir in dirs.iter().rev() {
        if dir.starts_with(&release_root) {
            io(release::seal_root(dir))?;
        } else {
            sync_dir(dir)?;
        }
    }
    sync_dir(app)?;
    Ok(Unpacked {
        release: crate::db::ReleaseRow {
            version: manifest.version.clone(),
            content_hash: release::hash_lines(lines.values()),
            size_bytes: release_bytes as i64,
            manifest: serde_json::to_string(&manifest)
                .map_err(|_| invalid("cannot encode the release manifest"))?,
            uploaded_at: crate::db::now_string(),
            // Re-validated with the same rule as an upload; an archive cannot import a
            // note the API would have refused.
            notes: release::clean_notes(metadata.release_notes.as_deref()).map_err(invalid)?,
        },
        metadata,
        variables,
    })
}
