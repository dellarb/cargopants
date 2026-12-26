//! Release archives: ZIP and tar validation (D7, D87), the release manifest (D9), the
//! deterministic content hash (D8) and staged extraction. Pure apart from writing the
//! staging tree, so the rules are unit-tested without a gateway. Both wire formats
//! yield the same normalised tree and the same D8 hash; only inspection differs.

use crate::{naming::MANIFEST_FILE, validate};
use icu_casemap::CaseMapper;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{Cursor, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use unicode_normalization::UnicodeNormalization;
use zip::{CompressionMethod, ZipArchive};

/// Standard PocketBase directories, present even when empty.
pub const NATIVE_DIRS: [&str; 3] = ["pb_hooks", "pb_migrations", "pb_public"];
/// D143: optional source of whatever `pb_public` was built from. Stored and downloadable,
/// never served, linked into a worker or executed.
pub const SOURCE_DIR: &str = "source";

/// D7 default limits (host settings).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub archive_bytes: u64,
    pub entries: usize,
    pub total_bytes: u64,
    pub file_bytes: u64,
    pub ratio: u64,
}
pub const LIMITS: Limits = Limits {
    archive_bytes: 64 * 1024 * 1024,
    entries: 10_000,
    total_bytes: 512 * 1024 * 1024,
    file_bytes: 128 * 1024 * 1024,
    ratio: 200,
};
/// Entries this small are exempt from the ratio rule: a few KiB of repeated bytes legitimately
/// compress beyond 200:1, and the total and per-file caps still bound them.
pub const RATIO_EXEMPT_BYTES: u64 = 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_ICON_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_PATH: usize = 1024;
const MAX_SEGMENT: usize = 255;
const MAX_DEPTH: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub enum ArchiveError {
    /// `archive_invalid`, with the offending path when there is one.
    Invalid {
        message: String,
        path: Option<String>,
    },
    /// `manifest_invalid`.
    Manifest(String),
    /// `incompatible_runtime`.
    Runtime {
        required: String,
        available: String,
    },
    /// `payload_too_large` (archive bytes) is checked by the caller; this is extraction work.
    TooLarge(String),
    /// Validation and extraction exceeded their bound (D23: 30 s).
    Timeout,
    Io(String),
}
pub(crate) fn invalid(message: impl Into<String>, path: Option<&str>) -> ArchiveError {
    ArchiveError::Invalid {
        message: message.into(),
        path: path.map(str::to_string),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::custom::Artifact>,
    pub version: String,
    pub pocketbase: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_variables: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// D9: strict JSON, ≤ 64 KiB, unknown keys refused, and (D84) a runtime that is exactly one
/// of `accepted` after normalisation.
pub fn parse_manifest(bytes: &[u8], accepted: &[&str]) -> Result<Manifest, ArchiveError> {
    let bad = |m: &str| ArchiveError::Manifest(m.to_string());
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(bad("manifest.json exceeds 64 KiB"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| bad("manifest.json is not UTF-8"))?;
    let mut m: Manifest = serde_json::from_str(text).map_err(|e| {
        use serde_json::error::Category::*;
        // serde messages can quote input; keep the category and the position only.
        let what = match e.classify() {
            Data => "unknown, duplicate or missing field, or wrong type",
            Syntax | Eof => "not valid JSON",
            Io => "unreadable",
        };
        ArchiveError::Manifest(format!(
            "manifest.json: {what} at line {} column {}",
            e.line(),
            e.column()
        ))
    })?;
    validate::release_version(&m.version)
        .map_err(|_| bad("version must match ^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$ without `..`"))?;
    let runtime = m.pocketbase.trim();
    let runtime = runtime.strip_prefix('v').unwrap_or(runtime);
    if !accepted.contains(&runtime) {
        return Err(ArchiveError::Runtime {
            required: m.pocketbase.chars().take(64).collect(),
            available: accepted.join(", "),
        });
    }
    m.pocketbase = runtime.into();
    if m.required_variables.len() > 100 {
        return Err(bad("required_variables holds at most 100 names"));
    }
    let mut seen = HashSet::new();
    for v in &m.required_variables {
        if validate::variable_name(v).is_err()
            || validate::is_reserved_prefix(v)
            || validate::is_launcher_controlled(v)
        {
            return Err(bad(
                "required_variables must be ordinary variable names (not PLATFORM_ or launcher-controlled)",
            ));
        }
        if !seen.insert(v) {
            return Err(bad("required_variables must be unique"));
        }
    }
    if m.name.as_ref().is_some_and(|n| n.chars().count() > 64) {
        return Err(bad("name exceeds 64 characters"));
    }
    if m.description
        .as_ref()
        .is_some_and(|d| d.chars().count() > 512)
    {
        return Err(bad("description exceeds 512 characters"));
    }
    Ok(m)
}

/// D58: a release note is bounded plain text, ≤ 1000 characters after trimming, and is
/// stored and returned verbatim apart from that trimming. Control characters are refused
/// so no caller can inject terminal escapes or a line break into the version history; a
/// note is data, never markup, and is never interpreted by the platform.
pub const MAX_NOTES_CHARS: usize = 1000;

/// `Ok(Some(note))` for a usable note, `Ok(None)` for an absent/blank one, `Err` for a note
/// the platform refuses. The caller-visible message is stable so the contract can cite it.
pub fn clean_notes(raw: Option<&str>) -> Result<Option<String>, String> {
    const REJECTED: &str =
        "release notes must be 1–1000 characters of single-line text with no control characters";
    let Some(raw) = raw else {
        return Ok(None);
    };
    let text = raw.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > MAX_NOTES_CHARS || text.chars().any(char::is_control) {
        return Err(REJECTED.into());
    }
    Ok(Some(text.to_string()))
}

/// The wire format of a release upload (D87). ZIP is the original D7 format; tar and
/// tar.gz carry the identical tree. The format is decided by the caller from
/// `Content-Type` and the bytes must parse as that format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    TarGzip,
    Tar,
}

/// One regular file of the normalised tree. `index` is the entry's ordinal in its
/// source archive: the central-directory index for ZIP, the running file count for tar.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub index: usize,
    pub path: String,
    pub size: u64,
}

/// What `inspect` accepted: the files to extract, the manifest and the declared size.
#[derive(Debug)]
pub struct Plan {
    inherited: Vec<(PathBuf, Entry)>,
    files: Vec<Entry>,
    pub manifest: Manifest,
    pub declared_bytes: u64,
    format: ArchiveFormat,
}

impl Plan {
    pub fn entry_count(&self) -> usize {
        self.files.len() + self.inherited.len()
    }
}

/// One path segment-level check of D7. Returns the NFC form.
pub(crate) fn check_path(raw: &[u8]) -> Result<(String, bool), ArchiveError> {
    let (body, is_dir) = portable_path(raw)?;
    let top = body.split('/').next().unwrap_or_default();
    let allowed = if !body.contains('/') {
        (top == MANIFEST_FILE && !is_dir)
            || ((NATIVE_DIRS.contains(&top) || top == SOURCE_DIR) && is_dir)
    } else {
        NATIVE_DIRS.contains(&top) || top == SOURCE_DIR
    };
    if !(allowed || body == "pb_runtime" && is_dir || body == crate::custom::FILE && !is_dir) {
        return Err(invalid(
            "expected manifest.json, pb_hooks/, pb_migrations/, pb_public/, source/ or pb_runtime/pocketbase",
            Some(&body),
        ));
    }
    if body
        .split('/')
        .any(|s| s.eq_ignore_ascii_case("node_modules"))
    {
        return Err(invalid("node_modules is not allowed", Some(&body)));
    }
    if !is_dir {
        let name = body
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if [".so", ".node", ".dll", ".dylib", ".exe"]
            .iter()
            .any(|ext| name.ends_with(ext))
        {
            return Err(invalid("native binaries are not allowed", Some(&body)));
        }
    }
    Ok((body, is_dir))
}

pub(crate) fn portable_path(raw: &[u8]) -> Result<(String, bool), ArchiveError> {
    let text =
        std::str::from_utf8(raw).map_err(|_| invalid("entry name is not valid UTF-8", None))?;
    let shown = Some(text);
    if text.len() > MAX_PATH {
        return Err(invalid("path longer than 1024 bytes", shown));
    }
    if text.contains('\\') || text.starts_with('/') {
        return Err(invalid(
            "absolute paths and backslashes are not allowed",
            shown,
        ));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Err(invalid("drive letters are not allowed", shown));
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(invalid(
            "control characters are not allowed in paths",
            shown,
        ));
    }
    let (body, is_dir) = match text.strip_suffix('/') {
        Some(b) => (b, true),
        None => (text, false),
    };
    let segments: Vec<&str> = body.split('/').collect();
    if segments.len() > MAX_DEPTH {
        return Err(invalid("path deeper than 32 segments", shown));
    }
    for s in &segments {
        if s.is_empty() || *s == "." || *s == ".." {
            return Err(invalid(
                "empty, `.` or `..` path segments are not allowed",
                shown,
            ));
        }
        if s.len() > MAX_SEGMENT {
            return Err(invalid("path segment longer than 255 bytes", shown));
        }
    }
    Ok((body.nfc().collect(), is_dir))
}

/// Refuse native executables by magic: ELF, Mach-O (incl. fat) and PE.
pub(crate) fn is_binary(head: &[u8]) -> bool {
    const MAGICS: [&[u8]; 7] = [
        b"\x7fELF",
        b"\xfe\xed\xfa\xce",
        b"\xfe\xed\xfa\xcf",
        b"\xce\xfa\xed\xfe",
        b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"MZ",
    ];
    MAGICS.iter().any(|m| head.starts_with(m))
}

fn local_header_agrees(
    reader: &mut (impl Read + Seek),
    header: u64,
    central: &[u8],
    name: &[u8],
) -> Option<u64> {
    let mut fixed = [0; 30];
    if reader.seek(SeekFrom::Start(header)).is_err() || reader.read_exact(&mut fixed).is_err() {
        return None;
    }
    let flags = u16::from_le_bytes([fixed[6], fixed[7]]);
    let name_len = u16::from_le_bytes([fixed[26], fixed[27]]) as usize;
    let extra_len = u16::from_le_bytes([fixed[28], fixed[29]]) as u64;
    let mut local_name = vec![0; name.len()];
    let agrees = fixed[..4] == [0x50, 0x4b, 0x03, 0x04]
        && flags & 1 == 0
        && fixed[6..10] == central[8..12]
        && (flags & 8 != 0
            || (fixed[14..18] == central[16..20]
                && (fixed[18..22] == central[20..24] || fixed[18..22] == [0xff; 4])
                && (fixed[22..26] == central[24..28] || fixed[22..26] == [0xff; 4])))
        && name_len == name.len()
        && reader.read_exact(&mut local_name).is_ok()
        && local_name == name;
    // Where the entry data starts, read from the local header itself. The reader's own
    // `data_start` is computed lazily (and is `None` for a raw entry), so it is not relied on.
    agrees.then(|| header + 30 + name_len as u64 + extra_len)
}

const CENTRAL_SIGNATURE: &[u8] = b"PK\x01\x02";
/// End-of-central-directory, ZIP64 end record and ZIP64 locator signatures.
const END_SIGNATURES: [&[u8]; 3] = [b"PK\x05\x06", b"PK\x06\x06", b"PK\x06\x07"];

/// Pin the archive end to the one canonical end-of-central-directory record: the record the
/// declared comment length places exactly at the end of the file. The reader finds its record
/// by scanning backwards for a signature, so a comment that carries a second record (and a
/// second central directory behind it) could present one set of entries to a validator and
/// another to a different reader. A comment is data, never structure: it may not contain a
/// record or locator signature, and the record this reader chose must be the canonical one.
fn check_archive_end<R: Read + Seek>(
    zip: &ZipArchive<R>,
    headers: &mut (impl Read + Seek),
) -> Result<(), ArchiveError> {
    let bad = || invalid("ambiguous end of central directory", None);
    let len = headers.seek(SeekFrom::End(0)).map_err(|_| bad())?;
    let window = len.min(22 + u16::MAX as u64);
    headers
        .seek(SeekFrom::Start(len - window))
        .map_err(|_| bad())?;
    let mut tail = vec![0; window as usize];
    headers.read_exact(&mut tail).map_err(|_| bad())?;
    let comment_len = zip.comment().len();
    let at = tail.len().checked_sub(22 + comment_len).ok_or_else(bad)?;
    let record = &tail[at..];
    if &record[..4] != END_SIGNATURES[0]
        || u16::from_le_bytes([record[20], record[21]]) as usize != comment_len
    {
        return Err(bad());
    }
    // Nothing in the comment may look like an end record, ZIP64 record or locator.
    if tail[at + 22..]
        .windows(4)
        .any(|w| END_SIGNATURES.contains(&w))
    {
        return Err(invalid("archive comment contains an end record", None));
    }
    // The record the reader used must be this one (ZIP64 sentinels defer to the reader).
    let entries = u16::from_le_bytes([record[10], record[11]]);
    let offset = u32::from_le_bytes([record[16], record[17], record[18], record[19]]);
    if (entries != u16::MAX && entries as usize != zip.len())
        || (offset != u32::MAX && u64::from(offset) != zip.central_directory_start())
    {
        return Err(bad());
    }
    Ok(())
}

/// D7 checks on a ZIP, before anything is written.
pub fn inspect(bytes: &[u8], limits: &Limits, accepted: &[&str]) -> Result<Plan, ArchiveError> {
    inspect_with(bytes, limits, accepted, ArchiveFormat::Zip, None)
}

/// D7/D87 inspection in the declared wire format, before anything is written. The
/// deadline bounds tar inspection (a whole decompression scan); ZIP inspection reads
/// only the central directory, so it needs none, but callers pass the shared one.
pub fn inspect_with(
    bytes: &[u8],
    limits: &Limits,
    accepted: &[&str],
    format: ArchiveFormat,
    deadline: Option<Instant>,
) -> Result<Plan, ArchiveError> {
    if format != ArchiveFormat::Zip {
        return inspect_tar(bytes, limits, accepted, format, deadline, None);
    }
    if bytes.len() as u64 > limits.archive_bytes {
        return Err(ArchiveError::TooLarge(
            "archive exceeds the size limit".into(),
        ));
    }
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| invalid(format!("not a readable single-disk ZIP: {e}"), None))?;
    let ZipEntries { files, total, .. } = inspect_entries(
        &mut zip,
        Cursor::new(bytes),
        limits,
        limits.entries.saturating_mul(MAX_DEPTH),
        check_path,
    )?;
    let m = files
        .iter()
        .find(|f| f.path == MANIFEST_FILE)
        .ok_or_else(|| {
            ArchiveError::Manifest("manifest.json is missing at the archive root".into())
        })?;
    if m.size > MAX_MANIFEST_BYTES {
        return Err(ArchiveError::Manifest(
            "manifest.json exceeds 64 KiB".into(),
        ));
    }
    let mut text = Vec::new();
    zip.by_index(m.index)
        .map_err(|e| invalid(format!("unreadable manifest: {e}"), Some(MANIFEST_FILE)))?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(|e| invalid(format!("unreadable manifest: {e}"), Some(MANIFEST_FILE)))?;
    let manifest = parse_manifest(&text, accepted)?;
    validate_icon(&manifest, |icon| {
        files.iter().find(|f| f.path == icon).map(|f| f.size)
    })?;
    Ok(Plan {
        inherited: Vec::new(),
        files,
        manifest,
        declared_bytes: total,
        format: ArchiveFormat::Zip,
    })
}

pub(crate) struct ZipEntries {
    pub files: Vec<Entry>,
    pub directories: Vec<String>,
    pub nodes: usize,
    pub total: u64,
}

/// The duplicate rules shared by every wire format (D7): paths equal after Unicode
/// NFC normalisation and full case folding are ambiguous, explicit directory entries
/// included, and implicit parents must keep one consistent spelling and kind.
struct SeenPaths {
    keys: HashSet<String>,
    paths: HashMap<String, (String, bool)>,
    max_nodes: usize,
    fold: icu_casemap::CaseMapperBorrowed<'static>,
}

impl SeenPaths {
    fn new(max_nodes: usize) -> SeenPaths {
        SeenPaths {
            keys: HashSet::new(),
            paths: HashMap::new(),
            max_nodes,
            fold: CaseMapper::new(),
        }
    }

    fn add(&mut self, path: &str, is_dir: bool) -> Result<(), ArchiveError> {
        let shown = Some(path);
        let fold = &self.fold;
        let key: String = fold.fold_string(path).nfc().collect();
        if !self.keys.insert(key) {
            return Err(invalid("duplicate or ambiguous path", shown));
        }
        for (name, dir) in path
            .match_indices('/')
            .map(|(i, _)| (&path[..i], true))
            .chain(std::iter::once((path, is_dir)))
        {
            let folded: String = fold.fold_string(name).nfc().collect();
            let prior = self
                .paths
                .entry(folded)
                .or_insert_with(|| (name.to_string(), dir));
            if prior.0 != name || prior.1 != dir {
                return Err(invalid("duplicate or ambiguous path", shown));
            }
            if self.paths.len() > self.max_nodes {
                return Err(ArchiveError::TooLarge(
                    "archive has too many files and directories".into(),
                ));
            }
        }
        Ok(())
    }

    fn nodes(&self) -> usize {
        self.paths.len()
    }
}

pub(crate) fn inspect_entries<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    mut headers: impl Read + Seek,
    limits: &Limits,
    max_nodes: usize,
    check_path: impl Fn(&[u8]) -> Result<(String, bool), ArchiveError>,
) -> Result<ZipEntries, ArchiveError> {
    if zip.len() > limits.entries {
        return Err(ArchiveError::TooLarge(format!(
            "archive has more than {} entries",
            limits.entries
        )));
    }
    check_archive_end(zip, &mut headers)?;
    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut seen = SeenPaths::new(max_nodes);
    let central_start = zip.central_directory_start();
    let mut central = central_start;
    let mut spans = Vec::new();
    let mut total: u64 = 0;
    for index in 0..zip.len() {
        let f = zip
            .by_index_raw(index)
            .map_err(|e| invalid(format!("unreadable entry: {e}"), None))?;
        // The ZIP reader indexes by name and silently collapses exact duplicates.
        let mut fixed = [0; 46];
        headers
            .seek(SeekFrom::Start(central))
            .and_then(|_| headers.read_exact(&mut fixed))
            .map_err(|_| invalid("unreadable central directory header", None))?;
        if !fixed.starts_with(CENTRAL_SIGNATURE) {
            return Err(invalid("unreadable central directory header", None));
        }
        let field_len = |i: usize| u16::from_le_bytes([fixed[i], fixed[i + 1]]) as usize;
        let mut raw = vec![0; field_len(28)];
        headers
            .read_exact(&mut raw)
            .map_err(|_| invalid("unreadable central directory name", None))?;
        let (path, is_dir) = check_path(&raw)?;
        let shown = Some(path.as_str());
        if f.central_header_start() != central || f.name_raw() != raw {
            return Err(invalid(
                "duplicate or ambiguous central directory entry",
                shown,
            ));
        }
        central += (46 + field_len(28) + field_len(30) + field_len(32)) as u64;
        if fixed[34..36] != [0, 0] {
            return Err(invalid("multi-disk entries are not allowed", shown));
        }
        if f.encrypted() {
            return Err(invalid("encrypted entries are not allowed", shown));
        }
        if !matches!(
            f.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(invalid(
                "only stored and deflate entries are allowed",
                shown,
            ));
        }
        let Some(data_start) = local_header_agrees(&mut headers, f.header_start(), &fixed, &raw)
        else {
            return Err(invalid(
                "local header does not match the central directory",
                shown,
            ));
        };
        let end = data_start.saturating_add(f.compressed_size());
        if end > central_start {
            return Err(invalid(
                "entry content overlaps the central directory",
                shown,
            ));
        }
        spans.push((f.header_start(), end));
        // Unix type bits: only regular files and directories (no symlinks, hardlinks, devices, FIFOs).
        if let Some(mode) = f.unix_mode() {
            let kind = mode & 0o170000;
            let ok = kind == 0 || (is_dir && kind == 0o040000) || (!is_dir && kind == 0o100000);
            if !ok {
                return Err(invalid(
                    "only regular files and directories are allowed (no links or special files)",
                    shown,
                ));
            }
        }
        seen.add(&path, is_dir)?;
        if is_dir {
            if f.size() != 0 {
                return Err(invalid("directory entries carry no content", shown));
            }
            directories.push(path);
            continue;
        }
        let size = f.size();
        if size > limits.file_bytes {
            return Err(ArchiveError::TooLarge(format!(
                "{path}: file exceeds the per-file limit"
            )));
        }
        if size > RATIO_EXEMPT_BYTES && size > f.compressed_size().saturating_mul(limits.ratio) {
            return Err(ArchiveError::TooLarge(format!(
                "{path}: compression ratio exceeds {}:1",
                limits.ratio
            )));
        }
        total = total.saturating_add(size);
        if total > limits.total_bytes {
            return Err(ArchiveError::TooLarge(
                "uncompressed size exceeds the limit".into(),
            ));
        }
        files.push(Entry { index, path, size });
    }
    let mut next = [0; 4];
    if headers
        .seek(SeekFrom::Start(central))
        .and_then(|_| headers.read_exact(&mut next))
        .is_ok()
        && next == CENTRAL_SIGNATURE
    {
        return Err(invalid(
            "duplicate or unindexed central directory entry",
            None,
        ));
    }
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err(invalid("local entries overlap", None));
    }
    let nodes = seen.nodes();
    Ok(ZipEntries {
        files,
        directories,
        nodes,
        total,
    })
}

/// A reader that counts what a tar scan decompresses and refuses past the cap or the
/// deadline, so a gzip bomb costs bounded work before anything is written (D87).
struct BoundedReader<R: Read> {
    inner: R,
    seen: u64,
    cap: u64,
    deadline: Instant,
}

impl<R: Read> BoundedReader<R> {
    fn new(inner: R, cap: u64, deadline: Instant) -> BoundedReader<R> {
        BoundedReader {
            inner,
            seen: 0,
            cap,
            deadline,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() > self.deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "archive inspection deadline",
            ));
        }
        // One byte past the cap is enough to refuse; never read unboundedly into buf.
        let want = (self.cap - self.seen.min(self.cap) + 1).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..want])?;
        self.seen += n as u64;
        if self.seen > self.cap {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "decompressed archive exceeds its bound",
            ));
        }
        Ok(n)
    }
}

enum TarSource<'a> {
    Plain(Cursor<&'a [u8]>),
    Gzip(Box<flate2::read::MultiGzDecoder<Cursor<&'a [u8]>>>),
}

impl Read for TarSource<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            TarSource::Plain(r) => r.read(buf),
            TarSource::Gzip(r) => r.read(buf),
        }
    }
}

fn tar_source<'a>(bytes: &'a [u8], gzipped: bool) -> TarSource<'a> {
    if gzipped {
        TarSource::Gzip(Box::new(flate2::read::MultiGzDecoder::new(Cursor::new(
            bytes,
        ))))
    } else {
        TarSource::Plain(Cursor::new(bytes))
    }
}

/// Decompressed-stream bound for a tar scan: the declared total plus generous
/// per-entry header/block overhead and slack for the two EOF blocks and padding.
fn tar_scan_cap(limits: &Limits) -> u64 {
    limits
        .total_bytes
        .saturating_add((limits.entries as u64).saturating_mul(8192))
        .saturating_add(1024 * 1024)
}

/// `tar -C tree .` prefixes every entry with `./`; that spelling (and a lone `.`
/// root entry) names the same tree as the bare path, so it is normalised away.
/// Nothing else is: absolute paths and wrapper directories keep failing `check_path`.
fn tar_normalize(raw: &[u8]) -> &[u8] {
    let mut p = raw;
    while let Some(rest) = p.strip_prefix(b"./") {
        p = rest;
    }
    p
}

fn shown_path(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).chars().take(200).collect()
}

/// D126 identifies the source release and native folders to replace in full.
pub(crate) struct Base {
    pub version: String,
    pub hash: String,
    pub replace: Vec<String>,
}

/// D87 tar inspection: one bounded scan over the headers (and the manifest), applying
/// the same path, duplicate and size rules as ZIP. There is no central directory to
/// trust, so declared sizes come from the headers the scan actually walked, the
/// decompressed stream is capped and timed, and after the tar EOF blocks only zero
/// padding may remain — draining also forces the gzip CRC check. Sparse entries and
/// pax size overrides are refused: both let a header declare one size and deliver
/// another, which is exactly the disagreement the ZIP checks exist to exclude.
pub(crate) fn inspect_tar(
    bytes: &[u8],
    limits: &Limits,
    accepted: &[&str],
    format: ArchiveFormat,
    deadline: Option<Instant>,
    base: Option<(&Path, &Base)>,
) -> Result<Plan, ArchiveError> {
    if bytes.len() as u64 > limits.archive_bytes {
        return Err(ArchiveError::TooLarge(
            "archive exceeds the size limit".into(),
        ));
    }
    let deadline = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(30));
    let bad = |_: std::io::Error| {
        if Instant::now() > deadline {
            ArchiveError::Timeout
        } else {
            invalid("not a readable tar archive", None)
        }
    };
    let mut archive = tar::Archive::new(BoundedReader::new(
        tar_source(bytes, format == ArchiveFormat::TarGzip),
        tar_scan_cap(limits),
        deadline,
    ));
    let mut files: Vec<Entry> = Vec::new();
    let mut seen = SeenPaths::new(limits.entries.saturating_mul(MAX_DEPTH));
    let mut total: u64 = 0;
    let mut count: usize = 0;
    let mut manifest_bytes: Option<Vec<u8>> = None;
    for entry in archive.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        if Instant::now() > deadline {
            return Err(ArchiveError::Timeout);
        }
        count += 1;
        if count > limits.entries {
            return Err(ArchiveError::TooLarge(format!(
                "archive has more than {} entries",
                limits.entries
            )));
        }
        let raw = entry.path_bytes().into_owned();
        let name = tar_normalize(&raw);
        let ty = entry.header().entry_type();
        if name.is_empty() || name == b"." {
            if ty == tar::EntryType::Directory {
                continue;
            }
            return Err(invalid("entry has no path", None));
        }
        let shown = shown_path(name);
        if !matches!(ty, tar::EntryType::Regular | tar::EntryType::Directory) {
            return Err(invalid(
                "only regular files and directories are allowed (no links or special files)",
                Some(&shown),
            ));
        }
        if let Some(exts) = entry.pax_extensions().map_err(bad)? {
            for ext in exts {
                let ext = ext.map_err(bad)?;
                let key = ext.key_bytes();
                if key == b"size" || key.starts_with(b"GNU.sparse.") {
                    return Err(invalid(
                        "sparse files and pax size overrides are not allowed",
                        Some(&shown),
                    ));
                }
            }
        }
        let is_dir = ty == tar::EntryType::Directory;
        if !is_dir && name.ends_with(b"/") {
            return Err(invalid(
                "regular entry type does not match its path",
                Some(&shown),
            ));
        }
        let mut checked: Vec<u8> = name.to_vec();
        if is_dir && !checked.ends_with(b"/") {
            checked.push(b'/');
        }
        let (path, is_dir) = check_path(&checked)?;
        seen.add(&path, is_dir)?;
        let size = entry.size();
        if is_dir {
            if size != 0 {
                return Err(invalid("directory entries carry no content", Some(&path)));
            }
            continue;
        }
        if size > limits.file_bytes {
            return Err(ArchiveError::TooLarge(format!(
                "{path}: file exceeds the per-file limit"
            )));
        }
        total = total.saturating_add(size);
        if total > limits.total_bytes {
            return Err(ArchiveError::TooLarge(
                "uncompressed size exceeds the limit".into(),
            ));
        }
        if path == MANIFEST_FILE {
            if size > MAX_MANIFEST_BYTES {
                return Err(ArchiveError::Manifest(
                    "manifest.json exceeds 64 KiB".into(),
                ));
            }
            let mut text = Vec::new();
            entry
                .by_ref()
                .take(MAX_MANIFEST_BYTES + 1)
                .read_to_end(&mut text)
                .map_err(|_| invalid("unreadable manifest", Some(MANIFEST_FILE)))?;
            manifest_bytes = Some(text);
        }
        let index = files.len();
        files.push(Entry { index, path, size });
    }
    // Drain whatever the tar walk stopped short of: gzip must end cleanly (CRC,
    // truncation, a further member) and only zero block padding may follow the
    // tar EOF blocks.
    let mut rest = archive.into_inner();
    let mut buf = [0u8; 8192];
    loop {
        let n = rest.read(&mut buf).map_err(bad)?;
        if n == 0 {
            break;
        }
        if buf[..n].iter().any(|&b| b != 0) {
            return Err(invalid(
                "trailing data after the end of the tar archive",
                None,
            ));
        }
    }
    let text = manifest_bytes.ok_or_else(|| {
        ArchiveError::Manifest("manifest.json is missing at the archive root".into())
    })?;
    let manifest = parse_manifest(&text, accepted)?;
    let mut inherited = Vec::new();
    if let Some((root, base)) = base {
        let io = |e: std::io::Error| ArchiveError::Io(e.to_string());
        let supplied: HashSet<_> = files.iter().map(|f| f.path.as_str()).collect();
        let mut pending = vec![root.to_owned()];
        while let Some(dir) = pending.pop() {
            for child in fs::read_dir(dir).map_err(io)? {
                if Instant::now() > deadline {
                    return Err(ArchiveError::Timeout);
                }
                let child = child.map_err(io)?;
                let source = child.path();
                let relative = source
                    .strip_prefix(root)
                    .expect("child of base")
                    .to_str()
                    .ok_or_else(|| invalid("invalid base path", None))?;
                let meta = fs::symlink_metadata(&source).map_err(io)?;
                if meta.is_dir() {
                    if !base.replace.iter().any(|d| d == relative) {
                        pending.push(source);
                    }
                    continue;
                }
                if !meta.is_file() {
                    return Err(invalid("invalid base file", Some(relative)));
                }
                let (path, _) = check_path(relative.as_bytes())?;
                if supplied.contains(path.as_str()) {
                    continue;
                }
                seen.add(&path, false)?;
                count += 1;
                total = total.saturating_add(meta.len());
                if count > limits.entries
                    || total > limits.total_bytes
                    || meta.len() > limits.file_bytes
                {
                    return Err(ArchiveError::TooLarge(
                        "merged release exceeds limits".into(),
                    ));
                }
                inherited.push((
                    source,
                    Entry {
                        path,
                        size: meta.len(),
                        index: 0,
                    },
                ));
            }
        }
    }
    validate_icon(&manifest, |icon| {
        files
            .iter()
            .chain(inherited.iter().map(|(_, f)| f))
            .find(|f| f.path == icon)
            .map(|f| f.size)
    })?;
    Ok(Plan {
        inherited,
        files,
        manifest,
        declared_bytes: total,
        format,
    })
}

pub(crate) fn validate_icon(
    manifest: &Manifest,
    size: impl FnOnce(&str) -> Option<u64>,
) -> Result<(), ArchiveError> {
    if let Some(icon) = &manifest.icon {
        let lower = icon.to_ascii_lowercase();
        let ok = icon.starts_with("pb_public/")
            && [".png", ".jpg", ".jpeg", ".webp"]
                .iter()
                .any(|e| lower.ends_with(e))
            && size(icon).is_some_and(|n| n <= MAX_ICON_BYTES);
        if !ok {
            return Err(ArchiveError::Manifest(
                "icon must name a PNG, JPEG or WebP file of at most 256 KiB inside pb_public/"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// Result of a successful extraction into the staging directory.
#[derive(Debug)]
pub struct Extracted {
    pub content_hash: String,
    pub size_bytes: u64,
}

/// Stream one planned file into staging: parents are created by us (archive
/// directory entries are never trusted), the file is created new with no-follow,
/// actual bytes are counted against the declared and allowed sizes, the binary
/// magic check runs on the first chunk, and the hash line is recorded.
#[allow(clippy::too_many_arguments)]
fn write_staged(
    reader: &mut dyn Read,
    entry: &Entry,
    staging: &Path,
    builder: &fs::DirBuilder,
    dirs: &mut Vec<PathBuf>,
    lines: &mut BTreeMap<Vec<u8>, String>,
    total: &mut u64,
    buf: &mut [u8],
    limits: &Limits,
    deadline: Instant,
) -> Result<(), ArchiveError> {
    let io = |e: std::io::Error| ArchiveError::Io(e.to_string());
    let shown = Some(entry.path.as_str());
    let target = staging.join(&entry.path);
    let mut parent = staging.to_path_buf();
    let segs: Vec<&str> = entry.path.split('/').collect();
    for s in &segs[..segs.len() - 1] {
        parent.push(s);
        match fs::symlink_metadata(&parent) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(invalid("path conflict while extracting", shown)),
            Err(_) => {
                builder.create(&parent).map_err(io)?;
                dirs.push(parent.clone());
            }
        }
    }
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&target)
        .map_err(io)?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut first = true;
    loop {
        let n = reader.read(buf).map_err(|e| {
            if Instant::now() > deadline {
                ArchiveError::Timeout
            } else {
                invalid(format!("corrupt entry: {e}"), shown)
            }
        })?;
        if n == 0 {
            break;
        }
        if first {
            first = false;
            if entry.path != crate::custom::FILE && is_binary(&buf[..n]) {
                return Err(invalid("native executables are not allowed", shown));
            }
        }
        written += n as u64;
        *total += n as u64;
        if written > entry.size || written > limits.file_bytes || *total > limits.total_bytes {
            return Err(ArchiveError::TooLarge(format!(
                "{}: decompressed size exceeds the declared or allowed size",
                entry.path
            )));
        }
        if Instant::now() > deadline {
            return Err(ArchiveError::Timeout);
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(io)?;
    }
    if written != entry.size {
        return Err(invalid(
            "decompressed size differs from the declared size",
            shown,
        ));
    }
    out.set_permissions(fs::Permissions::from_mode(
        if entry.path == crate::custom::FILE {
            0o400
        } else {
            0o444
        },
    ))
    .map_err(io)?;
    out.sync_all().map_err(io)?;
    lines.insert(
        entry.path.as_bytes().to_vec(),
        format!("{:x}  {}\n", hasher.finalize(), entry.path),
    );
    Ok(())
}

/// Extract the planned files into a fresh `staging` directory (created here, `0700`),
/// in whichever wire format the plan was inspected from.
/// count the bytes actually decompressed, hash them (D8), fsync, then make the tree
/// read-only (`0444` files, `0555` directories). Archive modes are ignored.
pub fn extract(
    bytes: &[u8],
    plan: &Plan,
    staging: &Path,
    limits: &Limits,
    deadline: Instant,
) -> Result<Extracted, ArchiveError> {
    let io = |e: std::io::Error| ArchiveError::Io(e.to_string());
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(staging).map_err(io)?;
    for d in NATIVE_DIRS {
        builder.create(staging.join(d)).map_err(io)?;
    }
    let mut dirs: Vec<PathBuf> = NATIVE_DIRS.iter().map(|d| staging.join(d)).collect();
    let mut lines: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    match plan.format {
        ArchiveFormat::Zip => {
            let mut zip = ZipArchive::new(Cursor::new(bytes))
                .map_err(|e| invalid(format!("not a readable ZIP: {e}"), None))?;
            for entry in &plan.files {
                if Instant::now() > deadline {
                    return Err(ArchiveError::Timeout);
                }
                let mut reader = zip.by_index(entry.index).map_err(|e| {
                    invalid(format!("unreadable entry: {e}"), Some(entry.path.as_str()))
                })?;
                write_staged(
                    &mut reader,
                    entry,
                    staging,
                    &builder,
                    &mut dirs,
                    &mut lines,
                    &mut total,
                    &mut buf,
                    limits,
                    deadline,
                )?;
            }
        }
        ArchiveFormat::TarGzip | ArchiveFormat::Tar => {
            // Extraction re-walks the same bounded stream and matches every file
            // against the plan inspection accepted; any disagreement refuses.
            let bad = |_: std::io::Error| {
                if Instant::now() > deadline {
                    ArchiveError::Timeout
                } else {
                    invalid("not a readable tar archive", None)
                }
            };
            let mut archive = tar::Archive::new(BoundedReader::new(
                tar_source(bytes, plan.format == ArchiveFormat::TarGzip),
                tar_scan_cap(limits),
                deadline,
            ));
            let mut ordinal = 0usize;
            for entry in archive.entries().map_err(bad)? {
                let mut entry = entry.map_err(bad)?;
                match entry.header().entry_type() {
                    tar::EntryType::Directory => continue,
                    tar::EntryType::Regular => {}
                    _ => {
                        return Err(invalid(
                            "only regular files and directories are allowed (no links or special files)",
                            None,
                        ));
                    }
                }
                let Some(plan_entry) = plan.files.get(ordinal) else {
                    return Err(invalid(
                        "archive changed between validation and extraction",
                        None,
                    ));
                };
                ordinal += 1;
                let raw = entry.path_bytes().into_owned();
                let (path, _) = check_path(tar_normalize(&raw))?;
                if path != plan_entry.path || entry.size() != plan_entry.size {
                    return Err(invalid(
                        "archive changed between validation and extraction",
                        Some(&plan_entry.path),
                    ));
                }
                write_staged(
                    &mut entry, plan_entry, staging, &builder, &mut dirs, &mut lines, &mut total,
                    &mut buf, limits, deadline,
                )?;
            }
            if ordinal != plan.files.len() {
                return Err(invalid(
                    "archive changed between validation and extraction",
                    None,
                ));
            }
        }
    }
    for (source, entry) in &plan.inherited {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(source)
            .map_err(io)?;
        write_staged(
            &mut file, entry, staging, &builder, &mut dirs, &mut lines, &mut total, &mut buf,
            limits, deadline,
        )?;
    }
    crate::custom::validate_tree(staging, &plan.manifest)
        .map_err(|err| ArchiveError::Manifest(err.to_string()))?;
    // Deepest first, so a parent is sealed after its children. The root stays writable
    // until `seal_root`: moving a directory to a new parent needs write access to it.
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in &dirs {
        fs::set_permissions(d, fs::Permissions::from_mode(0o555)).map_err(io)?;
        fs::File::open(d).and_then(|f| f.sync_all()).map_err(io)?;
    }
    fs::File::open(staging)
        .and_then(|f| f.sync_all())
        .map_err(io)?;
    Ok(Extracted {
        content_hash: hash_lines(lines.values()),
        size_bytes: total,
    })
}

/// D143: a published release tree as a tar.gz that the upload route accepts again.
pub fn pack_tree(root: &Path, out: impl Write) -> std::io::Result<()> {
    let gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            if !meta.is_file() {
                return Err(std::io::Error::other(
                    "the release tree contains a link or a special file",
                ));
            }
            let name = path
                .strip_prefix(root)
                .map_err(|_| std::io::Error::other("release path outside its root"))?;
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            let mut header = tar::Header::new_gnu();
            header.set_size(meta.len());
            header.set_mtime(meta.mtime().max(0) as u64);
            header.set_mode(if name == Path::new(crate::custom::FILE) {
                0o755
            } else {
                0o644
            });
            tar.append_data(&mut header, name, file)?;
        }
    }
    tar.into_inner()?.finish()?.flush()
}

/// Make a published release root read-only (`0555`) and durable.
pub fn seal_root(dir: &Path) -> std::io::Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555))?;
    fs::File::open(dir)?.sync_all()
}

/// D8: `"sha256:" + hex(SHA-256(L))`, `L` = one `sha256sum` line per regular file in
/// ascending byte order of path.
pub fn hash_lines<'a>(lines: impl Iterator<Item = &'a String>) -> String {
    let mut h = Sha256::new();
    for l in lines {
        h.update(l.as_bytes());
    }
    format!("sha256:{:x}", h.finalize())
}

/// D8 over a published release tree on disk. D59 uses this to bind a restored data pair to
/// the exact release row it was captured with: the archived code and the stored code must
/// hash to the row's `content_hash`. Symlinks and other non-regular entries are refused.
pub fn hash_tree(dir: &Path) -> std::io::Result<String> {
    fn walk(root: &Path, dir: &Path, lines: &mut BTreeMap<Vec<u8>, String>) -> std::io::Result<()> {
        let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                walk(root, &path, lines)?;
            } else if meta.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| std::io::Error::other("release path outside its root"))?;
                let relative: String = relative.to_string_lossy().nfc().collect();
                let digest = format!("{:x}", Sha256::digest(fs::read(&path)?));
                lines.insert(
                    relative.as_bytes().to_vec(),
                    format!("{digest}  {relative}\n"),
                );
            } else {
                return Err(std::io::Error::other(
                    "the release tree contains a link or a special file",
                ));
            }
        }
        Ok(())
    }
    let mut lines = BTreeMap::new();
    walk(dir, dir, &mut lines)?;
    Ok(hash_lines(lines.values()))
}

/// D8 over an in-memory tree (path → bytes); used by tests and the golden vector.
pub fn content_hash(files: &[(&str, &[u8])]) -> String {
    let lines: BTreeMap<Vec<u8>, String> = files
        .iter()
        .map(|(p, b)| {
            let p: String = p.nfc().collect();
            (
                p.as_bytes().to_vec(),
                format!("{:x}  {}\n", Sha256::digest(b), p),
            )
        })
        .collect();
    hash_lines(lines.values())
}

/// Remove a tree the platform owns without following symlinks, making read-only
/// directories writable first (releases are sealed `0555`). Directories owned by an app
/// identity (D49: its `pb_data` and `tmp/worker`) are removed through the gateway's
/// `DAC_OVERRIDE` instead; changing their mode would need `FOWNER`, which it does not keep.
pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    crate::fdtree::remove_tree(path)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use zip::{ZipWriter, write::SimpleFileOptions};

    pub const PB: &str = "0.43.1";

    #[test]
    fn release_notes_are_trimmed_bounded_single_line_text() {
        // Absent and blank are the same thing: no note.
        assert_eq!(clean_notes(None), Ok(None));
        assert_eq!(clean_notes(Some("")), Ok(None));
        assert_eq!(clean_notes(Some(" \t\r\n ")), Ok(None));
        // Stored trimmed, otherwise verbatim: no markup handling, no case folding.
        assert_eq!(
            clean_notes(Some("  Fix <b>bold</b> paging  ")),
            Ok(Some("Fix <b>bold</b> paging".into()))
        );
        assert_eq!(
            clean_notes(Some("$(rm -rf /) `id` ; echo hi")),
            Ok(Some("$(rm -rf /) `id` ; echo hi".into())),
            "a note is data, never a command"
        );
        // Characters, not bytes, and exact at the bound.
        let longest = "é".repeat(MAX_NOTES_CHARS);
        assert_eq!(clean_notes(Some(&longest)), Ok(Some(longest.clone())));
        assert!(clean_notes(Some(&"é".repeat(MAX_NOTES_CHARS + 1))).is_err());
        // A control character (a line break included) is refused, not stripped.
        for bad in [
            "two\nlines",
            "tab\there",
            "esc\u{1b}[31m",
            "nul\0",
            "bel\u{7}",
        ] {
            assert!(clean_notes(Some(bad)).is_err(), "{bad:?}");
        }
    }

    pub fn manifest(version: &str) -> String {
        format!(r#"{{"version":"{version}","pocketbase":"{PB}"}}"#)
    }

    /// Build a ZIP; `(name, bytes, unix mode)`.
    pub fn zip_of(entries: &[(&str, &[u8], Option<u32>)], method: CompressionMethod) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data, mode) in entries {
            let mut o = SimpleFileOptions::default().compression_method(method);
            if let Some(m) = mode {
                o = o.unix_permissions(*m);
            }
            if name.ends_with('/') {
                w.add_directory(name.trim_end_matches('/'), o).unwrap();
            } else {
                w.start_file(*name, o).unwrap();
                w.write_all(data).unwrap();
            }
        }
        w.finish().unwrap().into_inner()
    }

    fn ok_zip(extra: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
        let m = manifest("1.0.0");
        let mut e: Vec<(&str, &[u8], Option<u32>)> = vec![
            ("manifest.json", m.as_bytes(), None),
            ("pb_hooks/main.pb.js", b"// hook\n", None),
        ];
        e.extend_from_slice(extra);
        zip_of(&e, CompressionMethod::Stored)
    }

    fn err_of(bytes: &[u8]) -> ArchiveError {
        inspect(bytes, &LIMITS, &[PB])
            .map(|_| ())
            .and_then(|_| {
                let dir = tempfile::tempdir().unwrap();
                let plan = inspect(bytes, &LIMITS, &[PB]).unwrap();
                extract(
                    bytes,
                    &plan,
                    &dir.path().join("s"),
                    &LIMITS,
                    Instant::now() + std::time::Duration::from_secs(30),
                )
                .map(|_| ())
            })
            .unwrap_err()
    }

    /// D8 golden vector, computed independently with coreutils:
    /// `printf '%s  manifest.json\n%s  pb_public/index.html\n' $(printf 'a\n' | sha256sum | cut -d' ' -f1)
    ///  $(printf '' | sha256sum | cut -d' ' -f1) | sha256sum`.
    pub const GOLDEN: &str =
        "sha256:0660eb23b2e52f4d05a259ba31f0c4b09a1b1762d4c73f2c09f6ae87d976d165";

    #[test]
    fn golden_content_hash_vector() {
        // Input order does not matter: lines are sorted by path bytes.
        let h = content_hash(&[("pb_public/index.html", b""), ("manifest.json", b"a\n")]);
        assert_eq!(h, GOLDEN);
    }

    /// Set the Unix mode (type + permissions) of `name` in the central directory.
    fn patch_mode(z: &mut [u8], name: &str, mode: u32) {
        let n = name.as_bytes();
        let i = (0..z.len() - 46)
            .find(|&i| z[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] && z[i + 46..].starts_with(n))
            .expect("central header");
        z[i + 5] = 3; // made by Unix
        z[i + 38..i + 42].copy_from_slice(&(mode << 16).to_le_bytes());
    }
    fn with_mode(name: &'static str, mode: u32) -> Vec<u8> {
        let mut z = ok_zip(&[(name, b"/etc/passwd", None)]);
        patch_mode(&mut z, name, mode);
        z
    }

    #[test]
    fn hash_ignores_zip_metadata_order_compression_and_directories() {
        let m = manifest("1.0.0");
        let a = zip_of(
            &[
                ("manifest.json", m.as_bytes(), None),
                ("pb_public/", b"", None),
                ("pb_public/index.html", b"<p>hi</p>", Some(0o644)),
                ("pb_hooks/a.pb.js", b"// a", None),
            ],
            CompressionMethod::Stored,
        );
        let b = zip_of(
            &[
                ("pb_hooks/a.pb.js", b"// a", Some(0o600)),
                ("pb_public/index.html", b"<p>hi</p>", None),
                ("manifest.json", m.as_bytes(), Some(0o755)),
            ],
            CompressionMethod::Deflated,
        );
        let hash = |bytes: &[u8]| {
            let dir = tempfile::tempdir().unwrap();
            let plan = inspect(bytes, &LIMITS, &[PB]).unwrap();
            let x = extract(
                bytes,
                &plan,
                &dir.path().join("s"),
                &LIMITS,
                Instant::now() + std::time::Duration::from_secs(30),
            )
            .unwrap();
            // The tree is sealed read-only and normalised (all native dirs exist).
            let s = dir.path().join("s");
            assert!(s.join("pb_migrations").is_dir());
            let mode = fs::metadata(s.join("pb_public/index.html"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o444);
            seal_root(&s).unwrap();
            assert_eq!(
                fs::metadata(&s).unwrap().permissions().mode() & 0o777,
                0o555
            );
            remove_tree(&s).unwrap();
            assert!(!s.exists());
            x
        };
        let (ha, hb) = (hash(&a), hash(&b));
        assert_eq!(ha.content_hash, hb.content_hash);
        assert_eq!(
            ha.content_hash,
            content_hash(&[
                ("manifest.json", m.as_bytes()),
                ("pb_public/index.html", b"<p>hi</p>"),
                ("pb_hooks/a.pb.js", b"// a"),
            ])
        );
        assert_eq!(ha.size_bytes, (m.len() + 9 + 4) as u64);
        // Any byte change changes the hash.
        assert_ne!(
            ha.content_hash,
            content_hash(&[
                ("manifest.json", m.as_bytes()),
                ("pb_public/index.html", b"<p>hi!</p>"),
                ("pb_hooks/a.pb.js", b"// a"),
            ])
        );
    }

    /// A ZIP whose end-of-central-directory comment is `comment`.
    fn commented(comment: &[u8]) -> Vec<u8> {
        let mut z = ok_zip(&[]);
        let n = z.len();
        z[n - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        z.extend_from_slice(comment);
        z
    }

    #[test]
    fn a_zip_comment_is_data_and_cannot_carry_a_second_directory() {
        // A plain comment is allowed and changes nothing.
        let plain = commented(b"built by a release tool");
        assert!(inspect(&plain, &LIMITS, &[PB]).is_ok());
        // A comment that embeds a whole second archive tail (a benign-looking record the
        // reader would prefer, being nearest the end) is refused before any entry is read.
        let evil = ok_zip(&[("pb_public/../../x", b"x", None)]);
        let fake = ok_zip(&[]);
        let mut comment = b"x".to_vec();
        comment.extend_from_slice(&fake);
        let mut smuggled = evil.clone();
        let n = smuggled.len();
        smuggled[n - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        smuggled.extend_from_slice(&comment);
        assert!(inspect(&smuggled, &LIMITS, &[PB]).is_err());
        // Any end-record or ZIP64 signature inside the comment is refused.
        for sig in [b"PK\x05\x06", b"PK\x06\x06", b"PK\x06\x07"] {
            let z = commented(&[b"a".as_slice(), sig].concat());
            assert!(inspect(&z, &LIMITS, &[PB]).is_err(), "{sig:?}");
        }
        // Bytes after the record that the declared comment length does not cover.
        let mut trailing = ok_zip(&[]);
        trailing.extend_from_slice(b"junk");
        assert!(inspect(&trailing, &LIMITS, &[PB]).is_err());
        // A comment never relaxes extraction: an unsafe entry is still refused with one.
        let mut unsafe_commented = ok_zip(&[("pb_public/../x", b"x", None)]);
        let n = unsafe_commented.len();
        unsafe_commented[n - 2..].copy_from_slice(&1u16.to_le_bytes());
        unsafe_commented.push(b'c');
        assert!(inspect(&unsafe_commented, &LIMITS, &[PB]).is_err());
    }

    #[test]
    fn malicious_and_unsafe_archives_are_refused() {
        let m = manifest("1.0.0");
        let mb = m.as_bytes();
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("escape", ok_zip(&[("pb_public/../../x", b"x", None)])),
            ("dotdot", ok_zip(&[("../x", b"x", None)])),
            ("absolute", ok_zip(&[("/etc/passwd", b"x", None)])),
            ("backslash", ok_zip(&[("pb_public\\x", b"x", None)])),
            ("drive", ok_zip(&[("C:/x", b"x", None)])),
            ("dot", ok_zip(&[("pb_public/./x", b"x", None)])),
            ("empty segment", ok_zip(&[("pb_public//x", b"x", None)])),
            ("pb_data", ok_zip(&[("pb_data/data.db", b"x", None)])),
            ("other top", ok_zip(&[("server.js", b"x", None)])),
            (
                "node_modules",
                ok_zip(&[("pb_hooks/node_modules/a.js", b"x", None)]),
            ),
            ("so", ok_zip(&[("pb_hooks/lib.so", b"x", None)])),
            ("exe", ok_zip(&[("pb_public/a.EXE", b"x", None)])),
            (
                "elf",
                ok_zip(&[("pb_public/a.bin", b"\x7fELF\x02\x01", None)]),
            ),
            ("pe", ok_zip(&[("pb_public/a.bin", b"MZ\x90\x00", None)])),
            ("symlink", with_mode("pb_public/link", 0o120777)),
            ("fifo", with_mode("pb_public/fifo", 0o010644)),
            ("device", with_mode("pb_public/dev", 0o020644)),
            ("hardlink-ish socket", with_mode("pb_public/sock", 0o140644)),
            ("control", ok_zip(&[("pb_public/a\u{1}b", b"x", None)])),
            (
                "long segment",
                ok_zip(&[(&format!("pb_public/{}", "a".repeat(256)), b"x", None)]),
            ),
            (
                "deep",
                ok_zip(&[(&format!("pb_public/{}x", "d/".repeat(32)), b"x", None)]),
            ),
            (
                "duplicate case",
                ok_zip(&[
                    ("pb_public/A.txt", b"1", None),
                    ("pb_public/a.txt", b"2", None),
                ]),
            ),
            (
                "duplicate nfc",
                ok_zip(&[
                    ("pb_public/caf\u{e9}", b"1", None),
                    ("pb_public/cafe\u{301}", b"2", None),
                ]),
            ),
            (
                "file and dir",
                ok_zip(&[("pb_public/a", b"1", None), ("pb_public/a/b", b"2", None)]),
            ),
            (
                "no manifest",
                zip_of(
                    &[("pb_hooks/a.pb.js", b"x", None)],
                    CompressionMethod::Stored,
                ),
            ),
            (
                "manifest in dir",
                zip_of(
                    &[("pb_public/manifest.json", mb, None)],
                    CompressionMethod::Stored,
                ),
            ),
            ("not a zip", b"PK\x03\x04 definitely not a zip".to_vec()),
            ("empty", Vec::new()),
        ];
        for (what, bytes) in cases {
            let e = err_of(&bytes);
            assert!(
                matches!(e, ArchiveError::Invalid { .. } | ArchiveError::Manifest(_)),
                "{what}: {e:?}"
            );
        }
    }

    #[test]
    fn zip_bombs_and_oversize_entries_are_refused_before_or_while_writing() {
        let m = manifest("1.0.0");
        let zeros = vec![0u8; 3 * 1024 * 1024];
        let bomb = zip_of(
            &[
                ("manifest.json", m.as_bytes(), None),
                ("pb_public/zeros", &zeros, None),
            ],
            CompressionMethod::Deflated,
        );
        assert!(matches!(err_of(&bomb), ArchiveError::TooLarge(_)));
        let small = Limits {
            file_bytes: 1024,
            ..LIMITS
        };
        let big = ok_zip(&[("pb_public/big", &[7u8; 2048], None)]);
        assert!(matches!(
            inspect(&big, &small, &[PB]),
            Err(ArchiveError::TooLarge(_))
        ));
        let total = Limits {
            total_bytes: 100,
            ..LIMITS
        };
        assert!(matches!(
            inspect(&big, &total, &[PB]),
            Err(ArchiveError::TooLarge(_))
        ));
        let few = Limits {
            entries: 1,
            ..LIMITS
        };
        assert!(matches!(
            inspect(&big, &few, &[PB]),
            Err(ArchiveError::TooLarge(_))
        ));
        // A lying central directory (declared size smaller than the data) is caught while writing.
        let mut lying = ok_zip(&[("pb_public/x", b"0123456789", None)]);
        patch_declared_size(&mut lying, "pb_public/x", 4);
        let e = err_of(&lying);
        assert!(
            matches!(e, ArchiveError::TooLarge(_) | ArchiveError::Invalid { .. }),
            "{e:?}"
        );
        // Small, highly compressible files are fine.
        let ok = ok_zip(&[("pb_public/blank.json", &[b' '; 64 * 1024], None)]);
        assert!(inspect(&ok, &LIMITS, &[PB]).is_ok());
    }

    /// Rewrite the uncompressed size of `name` in both the local and the central header.
    fn patch_declared_size(z: &mut [u8], name: &str, size: u32) {
        let n = name.as_bytes();
        let mut i = 0;
        while i + 46 <= z.len() {
            let sig = [z[i], z[i + 1], z[i + 2], z[i + 3]];
            if sig == [0x50, 0x4b, 0x03, 0x04] && z[i + 30..].starts_with(n) {
                z[i + 22..i + 26].copy_from_slice(&size.to_le_bytes());
            }
            if sig == [0x50, 0x4b, 0x01, 0x02] && z[i + 46..].starts_with(n) {
                z[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
            }
            i += 1;
        }
    }

    #[test]
    fn local_and_central_headers_must_agree() {
        let mut z = ok_zip(&[("pb_public/abc", b"x", None)]);
        // Rename only the local header's copy of the name.
        let pos = z.windows(13).position(|w| w == b"pb_public/abc").unwrap();
        z[pos + 10] = b'x';
        let e = err_of(&z);
        assert!(matches!(e, ArchiveError::Invalid { .. }), "{e:?}");
    }

    #[test]
    fn duplicate_entries_and_folded_path_aliases_are_rejected() {
        for (a, b) in [
            ("pb_public/a", "pb_public/b"),
            ("pb_public/a/", "pb_public/b/"),
        ] {
            let data: &[u8] = if a.ends_with('/') { b"" } else { b"a" };
            let mut z = ok_zip(&[(a, data, None), (b, data, None)]);
            // ZipWriter disallows duplicate names. Give both ordinary entries the same name.
            let positions: Vec<_> = z
                .windows(b.len())
                .enumerate()
                .filter_map(|(i, name)| (name == b.as_bytes()).then_some(i))
                .collect();
            assert_eq!(positions.len(), 2);
            for i in positions {
                z[i..i + a.len()].copy_from_slice(a.as_bytes());
            }
            assert!(matches!(err_of(&z), ArchiveError::Invalid { .. }));
        }
        for (a, b) in [
            ("pb_public/Straße", "pb_public/STRASSE"),
            ("pb_public/Assets/a", "pb_public/assets/b"),
            ("pb_public/Assets/", "pb_public/assets/"),
        ] {
            let z = ok_zip(&[(a, b"", None), (b, b"", None)]);
            assert!(matches!(err_of(&z), ArchiveError::Invalid { .. }));
        }
    }

    #[test]
    fn manifest_rules() {
        let parse = |s: &str| parse_manifest(s.as_bytes(), &[PB]);
        let m = parse(r#"{"version":"1.2.0","pocketbase":" v0.43.1 ","required_variables":["SMTP_PASSWORD"],"name":"Notes"}"#).unwrap();
        assert_eq!((m.version.as_str(), m.pocketbase.as_str()), ("1.2.0", PB));
        assert_eq!(
            parse(r#"{"version":"1","pocketbase":"0.43.2"}"#),
            Err(ArchiveError::Runtime {
                required: "0.43.2".into(),
                available: PB.into()
            })
        );
        assert!(matches!(
            parse(r#"{"version":"1","pocketbase":">=0.43"}"#),
            Err(ArchiveError::Runtime { .. })
        ));
        for bad in [
            r#"{"version":"1","pocketbase":"0.43.1","extensions":{"pdfium":"required"}}"#,
            r#"{"version":"1","pocketbase":"0.43.1","extra":1}"#,
            r#"{"version":"1","version":"2","pocketbase":"0.43.1"}"#,
            r#"{"version":"../x","pocketbase":"0.43.1"}"#,
            r#"{"version":"a..b","pocketbase":"0.43.1"}"#,
            r#"{"pocketbase":"0.43.1"}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["PLATFORM_MODE"]}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["HOME"]}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["PB_TRUSTED_PROXY_HEADERS"]}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["PB_CLIENT_ADDRESS"]}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["A","A"]}"#,
            r#"{"version":"1","pocketbase":"0.43.1","required_variables":["lower"]}"#,
            "not json",
        ] {
            assert!(
                matches!(parse(bad), Err(ArchiveError::Manifest(_))),
                "{bad}"
            );
        }
        let long = format!(
            r#"{{"version":"1","pocketbase":"0.43.1","name":"{}"}}"#,
            "n".repeat(65)
        );
        assert!(matches!(parse(&long), Err(ArchiveError::Manifest(_))));
        // Icon must exist under pb_public, be a raster type and small.
        let with_icon = |icon: &str, files: &[(&str, &[u8], Option<u32>)]| {
            let m = format!(r#"{{"version":"1","pocketbase":"0.43.1","icon":"{icon}"}}"#);
            let mut e: Vec<(&str, &[u8], Option<u32>)> =
                vec![("manifest.json", m.as_bytes(), None)];
            e.extend_from_slice(files);
            inspect(&zip_of(&e, CompressionMethod::Stored), &LIMITS, &[PB])
        };
        assert!(with_icon("pb_public/i.png", &[("pb_public/i.png", b"x", None)]).is_ok());
        assert!(with_icon("pb_public/i.svg", &[("pb_public/i.svg", b"x", None)]).is_err());
        assert!(with_icon("pb_public/missing.png", &[]).is_err());
        assert!(with_icon("pb_hooks/i.png", &[("pb_hooks/i.png", b"x", None)]).is_err());
        assert!(
            with_icon(
                "pb_public/i.png",
                &[("pb_public/i.png", &[1u8; 300 * 1024], None)]
            )
            .is_err()
        );
    }

    #[test]
    fn missing_native_directories_are_normalised_and_timeouts_abort() {
        let m = manifest("1.0.0");
        let z = zip_of(
            &[("manifest.json", m.as_bytes(), None)],
            CompressionMethod::Stored,
        );
        let plan = inspect(&z, &LIMITS, &[PB]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = dir.path().join("s");
        extract(
            &z,
            &plan,
            &s,
            &LIMITS,
            Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap();
        for d in NATIVE_DIRS {
            assert!(s.join(d).is_dir());
        }
        let late = extract(
            &z,
            &plan,
            &dir.path().join("t"),
            &LIMITS,
            Instant::now() - std::time::Duration::from_secs(1),
        );
        assert_eq!(late.unwrap_err(), ArchiveError::Timeout);
        remove_tree(&s).unwrap();
    }

    fn gzip_of(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    /// A tar of regular files (a trailing `/` name becomes a directory entry),
    /// gzipped when asked. Built with the `tar` crate's writer.
    fn tar_of(entries: &[(&str, &[u8])], gzipped: bool) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (name, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            if name.ends_with('/') {
                h.set_entry_type(tar::EntryType::Directory);
            }
            h.set_cksum();
            b.append_data(&mut h, *name, *data).unwrap();
        }
        let bytes = b.into_inner().unwrap();
        if gzipped { gzip_of(&bytes) } else { bytes }
    }

    fn ok_tar(extra: &[(&str, &[u8])], gzipped: bool) -> Vec<u8> {
        let m = manifest("1.0.0");
        let mut e: Vec<(&str, &[u8])> = vec![
            ("pb_hooks/main.pb.js", b"// hook\n"),
            ("manifest.json", m.as_bytes()),
        ];
        e.extend_from_slice(extra);
        tar_of(&e, gzipped)
    }

    fn tar_inspect(bytes: &[u8], gzipped: bool, limits: &Limits) -> Result<Plan, ArchiveError> {
        inspect_with(
            bytes,
            limits,
            &[PB],
            if gzipped {
                ArchiveFormat::TarGzip
            } else {
                ArchiveFormat::Tar
            },
            Some(Instant::now() + std::time::Duration::from_secs(30)),
        )
    }

    fn tar_hash(bytes: &[u8], gzipped: bool) -> String {
        let dir = tempfile::tempdir().unwrap();
        let plan = tar_inspect(bytes, gzipped, &LIMITS).unwrap();
        let x = extract(
            bytes,
            &plan,
            &dir.path().join("s"),
            &LIMITS,
            Instant::now() + std::time::Duration::from_secs(30),
        )
        .unwrap();
        x.content_hash
    }

    fn err_of_tar(bytes: &[u8], gzipped: bool) -> ArchiveError {
        tar_inspect(bytes, gzipped, &LIMITS)
            .map(|_| ())
            .and_then(|_| {
                let dir = tempfile::tempdir().unwrap();
                let plan = tar_inspect(bytes, gzipped, &LIMITS).unwrap();
                extract(
                    bytes,
                    &plan,
                    &dir.path().join("s"),
                    &LIMITS,
                    Instant::now() + std::time::Duration::from_secs(30),
                )
                .map(|_| ())
            })
            .unwrap_err()
    }

    fn raw_header(name: &str, typeflag: u8, size: u64, linkname: &str) -> [u8; 512] {
        let mut h = [0u8; 512];
        let num = |h: &mut [u8; 512], off: usize, len: usize, v: u64| {
            let s = format!("{:0>width$o}\0", v, width = len - 1);
            h[off..off + len].copy_from_slice(s.as_bytes());
        };
        h[..name.len()].copy_from_slice(name.as_bytes());
        num(&mut h, 100, 8, 0o644);
        num(&mut h, 124, 12, size);
        h[156] = typeflag;
        if !linkname.is_empty() {
            h[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
        }
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        for b in &mut h[148..156] {
            *b = b' ';
        }
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..156].copy_from_slice(format!("{:06o}\0 ", sum).as_bytes());
        h
    }

    fn raw_entry(out: &mut Vec<u8>, name: &str, typeflag: u8, data: &[u8], linkname: &str) {
        out.extend_from_slice(&raw_header(name, typeflag, data.len() as u64, linkname));
        out.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        out.resize(out.len() + pad, 0);
    }

    /// Hand-built tar bytes (Builder will not emit the hostile shapes below).
    fn raw_tar(entries: &[(&str, u8, &[u8], &str)], gzipped: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, ty, data, link) in entries {
            raw_entry(&mut out, name, *ty, data, link);
        }
        out.extend_from_slice(&[0u8; 1024]);
        if gzipped { gzip_of(&out) } else { out }
    }

    fn pax_data(records: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in records {
            let body = format!(" {k}={v}\n");
            let mut len = body.len() + 1;
            loop {
                let s = format!("{len}{body}");
                if s.len() == len {
                    out.extend_from_slice(s.as_bytes());
                    break;
                }
                len = s.len();
            }
        }
        out
    }

    #[test]
    fn tar_and_zip_of_the_same_tree_hash_the_same() {
        let extra: &[(&str, &[u8])] = &[
            ("pb_public/index.html", b"<p>hi</p>"),
            ("pb_hooks/a.pb.js", b"// a"),
        ];
        let extra_zip: Vec<(&str, &[u8], Option<u32>)> =
            extra.iter().map(|(n, d)| (*n, *d, None)).collect();
        let zip = ok_zip(&extra_zip);
        let dir = tempfile::tempdir().unwrap();
        let plan = inspect(&zip, &LIMITS, &[PB]).unwrap();
        let zip_hash = extract(
            &zip,
            &plan,
            &dir.path().join("s"),
            &LIMITS,
            Instant::now() + std::time::Duration::from_secs(30),
        )
        .unwrap()
        .content_hash;
        // The manifest is not the first tar entry (ok_tar leads with a hook), and
        // directory entries are optional in both formats.
        assert_eq!(tar_hash(&ok_tar(extra, true), true), zip_hash);
        assert_eq!(tar_hash(&ok_tar(extra, false), false), zip_hash);
        let m = manifest("1.0.0");
        assert_eq!(
            zip_hash,
            content_hash(&[
                ("manifest.json", m.as_bytes()),
                ("pb_hooks/main.pb.js", b"// hook\n"),
                ("pb_hooks/a.pb.js", b"// a"),
                ("pb_public/index.html", b"<p>hi</p>"),
            ])
        );
    }

    #[test]
    fn tar_dot_slash_prefixes_and_root_entry_are_normalised() {
        // Hand-built so the `./` bytes are really in the archive, as `tar -C tree .`
        // emits them; a lone root directory entry rides along.
        let m = manifest("1.0.0");
        let bytes = raw_tar(
            &[
                ("./", b'5', b"", ""),
                ("./manifest.json", b'0', m.as_bytes(), ""),
                ("./pb_hooks/", b'5', b"", ""),
                ("./pb_hooks/main.pb.js", b'0', b"// hook\n", ""),
            ],
            true,
        );
        assert_eq!(
            tar_hash(&bytes, true),
            content_hash(&[
                ("manifest.json", m.as_bytes()),
                ("pb_hooks/main.pb.js", b"// hook\n"),
            ])
        );
        assert_eq!(
            tar_hash(&bytes, true),
            tar_hash(
                &raw_tar(
                    &[
                        ("manifest.json", b'0', m.as_bytes(), ""),
                        ("pb_hooks/main.pb.js", b'0', b"// hook\n", ""),
                    ],
                    true
                ),
                true
            )
        );
    }

    #[test]
    fn malicious_tar_archives_are_refused() {
        let m = manifest("1.0.0");
        let mb = m.as_bytes();
        let man: (&str, u8, &[u8], &str) = ("manifest.json", b'0', mb, "");
        let cases: Vec<(&str, Vec<u8>, bool)> = vec![
            (
                "escape",
                raw_tar(&[man, ("pb_public/../../x", b'0', b"x", "")], true),
                true,
            ),
            (
                "dotdot",
                raw_tar(&[man, ("../x", b'0', b"x", "")], true),
                true,
            ),
            (
                "absolute",
                raw_tar(&[man, ("/etc/passwd", b'0', b"x", "")], true),
                true,
            ),
            (
                "backslash",
                raw_tar(&[man, ("pb_public\\x", b'0', b"x", "")], true),
                true,
            ),
            (
                "wrapper dir",
                raw_tar(
                    &[
                        ("app/manifest.json", b'0', mb, ""),
                        ("app/pb_hooks/main.pb.js", b'0', b"x", ""),
                    ],
                    true,
                ),
                true,
            ),
            (
                "pb_data",
                raw_tar(&[man, ("pb_data/data.db", b'0', b"x", "")], true),
                true,
            ),
            (
                "other top",
                raw_tar(&[man, ("server.js", b'0', b"x", "")], false),
                false,
            ),
            (
                "node_modules",
                raw_tar(&[man, ("pb_hooks/node_modules/a.js", b'0', b"x", "")], true),
                true,
            ),
            (
                "so",
                raw_tar(&[man, ("pb_hooks/lib.so", b'0', b"x", "")], true),
                true,
            ),
            (
                "elf",
                raw_tar(
                    &[man, ("pb_public/a.bin", b'0', b"\x7fELF\x02\x01", "")],
                    true,
                ),
                true,
            ),
            (
                "symlink",
                raw_tar(&[man, ("pb_public/link", b'2', b"", "manifest.json")], true),
                true,
            ),
            (
                "hardlink",
                raw_tar(&[man, ("pb_public/link", b'1', b"", "manifest.json")], true),
                true,
            ),
            (
                "fifo",
                raw_tar(&[man, ("pb_public/fifo", b'6', b"", "")], true),
                true,
            ),
            (
                "char dev",
                raw_tar(&[man, ("pb_public/dev", b'3', b"", "")], true),
                true,
            ),
            (
                "dup after ./ strip",
                raw_tar(&[man, ("./manifest.json", b'0', mb, "")], true),
                true,
            ),
            (
                "dup case",
                raw_tar(
                    &[
                        man,
                        ("pb_public/A.txt", b'0', b"1", ""),
                        ("pb_public/a.txt", b'0', b"2", ""),
                    ],
                    true,
                ),
                true,
            ),
            (
                "dir with content",
                raw_tar(&[man, ("pb_public/", b'5', b"abc", "")], true),
                true,
            ),
            (
                "regular with slash",
                raw_tar(&[man, ("pb_public/x/", b'0', b"x", "")], true),
                true,
            ),
            (
                "no manifest",
                tar_of(&[("pb_hooks/a.pb.js", b"x")], true),
                true,
            ),
            (
                "manifest in dir",
                tar_of(&[("pb_public/manifest.json", mb)], true),
                true,
            ),
            (
                "not a tar",
                gzip_of(b"hello, definitely not a tar archive"),
                true,
            ),
            ("empty gzip", gzip_of(b""), true),
            ("empty tar", raw_tar(&[], false), false),
            (
                "pax size override",
                raw_tar(
                    &[
                        man,
                        ("PaxHeaders/x", b'x', &pax_data(&[("size", "999999")]), ""),
                        ("pb_public/x", b'0', b"hi", ""),
                    ],
                    true,
                ),
                true,
            ),
            (
                "pax sparse",
                raw_tar(
                    &[
                        man,
                        (
                            "PaxHeaders/x",
                            b'x',
                            &pax_data(&[
                                ("GNU.sparse.major", "1"),
                                ("GNU.sparse.minor", "0"),
                                ("GNU.sparse.name", "pb_public/x"),
                                ("GNU.sparse.realsize", "1048576"),
                            ]),
                            "",
                        ),
                        ("pb_public/x", b'0', b"hi", ""),
                    ],
                    true,
                ),
                true,
            ),
        ];
        for (what, bytes, gz) in cases {
            let e = err_of_tar(&bytes, gz);
            assert!(
                matches!(e, ArchiveError::Invalid { .. } | ArchiveError::Manifest(_)),
                "{what}: {e:?}"
            );
        }
        // A GNU sparse (typeflag `S`) entry built through the writer's header API:
        // one stored block, a realsize claiming far more. Refused either by the
        // reader's sparse bookkeeping or by the entry-type check.
        let mut b = tar::Builder::new(Vec::new());
        let mut mh = tar::Header::new_gnu();
        mh.set_size(mb.len() as u64);
        mh.set_mode(0o644);
        mh.set_cksum();
        b.append_data(&mut mh, "manifest.json", mb).unwrap();
        let mut sh = tar::Header::new_gnu();
        sh.set_size(512);
        sh.set_mode(0o644);
        sh.set_entry_type(tar::EntryType::GNUSparse);
        let octal = |v: u64| {
            let mut a = [0u8; 12];
            a[..11].copy_from_slice(format!("{:011o}", v).as_bytes());
            a
        };
        {
            let gnu = sh.as_gnu_mut().unwrap();
            gnu.sparse[0].offset = octal(0);
            gnu.sparse[0].numbytes = octal(512);
            gnu.realsize = octal(1048576);
        }
        sh.set_cksum();
        b.append(&sh, &vec![0u8; 512][..]).unwrap();
        let sparse = gzip_of(&b.into_inner().unwrap());
        let e = err_of_tar(&sparse, true);
        assert!(
            matches!(e, ArchiveError::Invalid { .. } | ArchiveError::Manifest(_)),
            "gnu sparse: {e:?}"
        );
    }

    #[test]
    fn tar_gzip_framing_is_checked_to_the_end() {
        let valid = ok_tar(&[], true);
        // Truncated stream.
        let e = err_of_tar(&valid[..valid.len() / 2], true);
        assert!(
            matches!(e, ArchiveError::Invalid { .. }),
            "truncated: {e:?}"
        );
        // Corrupt trailer (CRC / length live in the last 8 bytes).
        let mut corrupt = valid.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xff;
        let e = err_of_tar(&corrupt, true);
        assert!(matches!(e, ArchiveError::Invalid { .. }), "corrupt: {e:?}");
        // Junk after the gzip member.
        let mut junk = valid.clone();
        junk.extend_from_slice(b"junk");
        let e = err_of_tar(&junk, true);
        assert!(matches!(e, ArchiveError::Invalid { .. }), "junk: {e:?}");
        // Non-zero bytes inside the gzip, after the tar EOF blocks: the plain
        // stream ends with the two zero EOF blocks (and any block padding).
        let mut plain = ok_tar(&[], false);
        assert!(plain.len() >= 2048 && plain[plain.len() - 1] == 0);
        let last = plain.len() - 1;
        plain[last] = b'x';
        let e = err_of_tar(&gzip_of(&plain), true);
        assert!(
            matches!(e, ArchiveError::Invalid { .. }),
            "padded junk: {e:?}"
        );
        // Plain tar with junk after the padding.
        let mut plain_junk = ok_tar(&[], false);
        plain_junk.extend_from_slice(b"junk");
        let e = err_of_tar(&plain_junk, false);
        assert!(
            matches!(e, ArchiveError::Invalid { .. }),
            "plain junk: {e:?}"
        );
        // Concatenated gzip members are one ordinary gunzip stream.
        let plain2 = ok_tar(&[], false);
        let split = 1000;
        let mut multi = gzip_of(&plain2[..split]);
        multi.extend_from_slice(&gzip_of(&plain2[split..]));
        assert_eq!(tar_hash(&multi, true), tar_hash(&valid, true));
        // The declared format must match the bytes.
        let e =
            inspect_with(&ok_zip(&[]), &LIMITS, &[PB], ArchiveFormat::TarGzip, None).unwrap_err();
        assert!(matches!(e, ArchiveError::Invalid { .. }), "mismatch: {e:?}");
    }

    #[test]
    fn tar_longname_and_pax_path_are_the_paths_that_are_validated() {
        let m = manifest("1.0.0");
        let mb = m.as_bytes();
        let man: (&str, u8, &[u8], &str) = ("manifest.json", b'0', mb, "");
        // GNU longname: the `L` entry, not the truncated header name, is the path.
        let long = format!("pb_public/{}.txt", "a".repeat(200));
        let mut longname = long.as_bytes().to_vec();
        longname.push(0);
        let bytes = raw_tar(
            &[
                man,
                ("@LongLink", b'L', &longname, ""),
                ("pb_public/short", b'0', b"x", ""),
            ],
            true,
        );
        let plan = tar_inspect(&bytes, true, &LIMITS).unwrap();
        assert!(plan.files.iter().any(|f| f.path == long), "{plan:?}");
        assert!(tar_hash(&bytes, true).starts_with("sha256:"));
        // Pax `path`: the override names the file, so it is what extraction writes
        // and what the duplicate rules see.
        let bytes = raw_tar(
            &[
                man,
                (
                    "PaxHeaders/x",
                    b'x',
                    &pax_data(&[("path", "pb_public/real.txt")]),
                    "",
                ),
                ("dummy", b'0', b"y", ""),
            ],
            true,
        );
        let plan = tar_inspect(&bytes, true, &LIMITS).unwrap();
        assert!(
            plan.files.iter().any(|f| f.path == "pb_public/real.txt"),
            "{plan:?}"
        );
        assert!(tar_hash(&bytes, true).starts_with("sha256:"));
    }

    #[test]
    fn tar_limits_and_deadline_are_refused_before_extraction() {
        let zeros = vec![0u8; 3 * 1024 * 1024];
        let bomb = ok_tar(&[("pb_public/zeros", &zeros)], true);
        let too_total = Limits {
            total_bytes: 1024,
            ..LIMITS
        };
        assert!(matches!(
            tar_inspect(&bomb, true, &too_total),
            Err(ArchiveError::TooLarge(_))
        ));
        let too_file = Limits {
            file_bytes: 1024,
            ..LIMITS
        };
        assert!(matches!(
            tar_inspect(&bomb, true, &too_file),
            Err(ArchiveError::TooLarge(_))
        ));
        let too_few = Limits {
            entries: 1,
            ..LIMITS
        };
        assert!(matches!(
            tar_inspect(&bomb, true, &too_few),
            Err(ArchiveError::TooLarge(_))
        ));
        // Small, highly compressible files are fine without a per-entry ratio:
        // the total cap and the deadline bound the work instead (D87).
        let ok = ok_tar(&[("pb_public/blank.json", &vec![b' '; 64 * 1024])], true);
        assert!(tar_inspect(&ok, true, &LIMITS).is_ok());
        let late = inspect_with(
            &bomb,
            &LIMITS,
            &[PB],
            ArchiveFormat::TarGzip,
            Some(Instant::now() - std::time::Duration::from_secs(1)),
        );
        assert_eq!(late.unwrap_err(), ArchiveError::Timeout);
    }
}
