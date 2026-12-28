//! Hostile-input safe IPA unpacking (zip-slip, symlink escape, zip-bomb protection) and re-packing.

use std::collections::HashSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ql_types::{ErrorCode, QlError};
use walkdir::WalkDir;
use zip::read::ZipReadOptions;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Maximum uncompressed size allowed when unpacking an IPA (4 GiB).
const MAX_UNPACKED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

const MAX_IPA_ENTRIES: usize = 20_000;
const MAX_COMPRESSION_RATIO: u64 = 500;
const MIN_RATIO_CHECK_BYTES: u64 = 1024 * 1024;

fn validate_archive_entry(compressed: u64, uncompressed: u64) -> Result<(), QlError> {
    if uncompressed > MAX_UNPACKED_BYTES
        || (uncompressed >= MIN_RATIO_CHECK_BYTES
            && uncompressed > compressed.saturating_mul(MAX_COMPRESSION_RATIO))
    {
        return Err(QlError::new(
            ErrorCode::IpaCorruptArchive,
            "ZIP entry exceeds the unpacked size or compression ratio limit",
            false,
        ));
    }
    Ok(())
}

/// Safely extracts a `.ipa` archive into `dest_dir`, rejecting zip-slip, absolute paths,
/// NUL bytes, and zip-bombs.
pub fn unpack_ipa_safe(ipa_path: &Path, dest_dir: &Path) -> Result<PathBuf, QlError> {
    unpack_archive(ipa_path, dest_dir, false).map(|(app, _)| app)
}

// Only map immutable files created inside inspect_ipa's private temporary
// directory. Public analysis of caller-owned or editable files always copies.
pub(super) struct Binary(BinaryStorage);

enum BinaryStorage {
    Owned(Vec<u8>),
    Mapped(std::ptr::NonNull<libc::c_void>, usize),
}

#[allow(unsafe_code)]
impl Binary {
    pub(super) fn read(path: &Path, private_inspection: bool) -> Option<Self> {
        use std::os::fd::AsRawFd;
        if private_inspection
            && let Ok(file) = File::open(path)
            && let Ok(meta) = file.metadata()
            && meta.is_file()
            && (1024 * 1024..=isize::MAX as u64).contains(&meta.len())
        {
            let len = meta.len() as usize;
            // SAFETY: the descriptor stays open through mmap, offset zero is
            // aligned, and extraction has finished with all writers closed.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_PRIVATE,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr != libc::MAP_FAILED {
                if let Some(addr) = std::ptr::NonNull::new(ptr) {
                    return Some(Self(BinaryStorage::Mapped(addr, len)));
                }
                // SAFETY: a successful mapping at zero cannot back a Rust slice.
                unsafe {
                    libc::munmap(ptr, len);
                }
            }
        }
        std::fs::read(path)
            .ok()
            .map(|data| Self(BinaryStorage::Owned(data)))
    }
}

#[allow(unsafe_code)]
impl AsRef<[u8]> for Binary {
    fn as_ref(&self) -> &[u8] {
        match &self.0 {
            BinaryStorage::Owned(bytes) => bytes,
            // SAFETY: this mapping is read-only, non-null and exclusively
            // owned until drop. No mutation or cleanup occurs during inspection.
            BinaryStorage::Mapped(ptr, len) => unsafe {
                std::slice::from_raw_parts(ptr.as_ptr().cast(), *len)
            },
        }
    }
}

#[allow(unsafe_code)]
impl Drop for Binary {
    fn drop(&mut self) {
        if let BinaryStorage::Mapped(addr, len) = self.0 {
            // SAFETY: the original mapping is released exactly once.
            unsafe {
                libc::munmap(addr.as_ptr(), len);
            }
        }
    }
}

/// Inspects every archive entry, materializing media only if preflight needs it.
pub fn inspect_ipa(
    ipa_path: &Path,
    ignore_preflight_errors: bool,
) -> Result<crate::PreflightReport, QlError> {
    let staging = tempfile::Builder::new()
        .prefix("ql-inspect-")
        .tempdir()
        .map_err(io_err)?;
    let (app, media) = unpack_archive(ipa_path, &staging.path().join("inspect"), true)?;
    if media != InspectionMedia::WithLinks {
        let report = crate::analyze_bundle(&app, ignore_preflight_errors, true);
        // An executable can itself have a media extension. Parsing its empty
        // placeholder fails, so retry with a complete extraction in that case.
        if media == InspectionMedia::Complete || report.is_ok() {
            return report;
        }
    }
    // A link can expose media under a plist or icon name. Inspect the original
    // contents in that case, using a separate, empty extraction directory.
    let app = unpack_ipa_safe(ipa_path, &staging.path().join("complete"))?;
    crate::analyze_bundle(&app, ignore_preflight_errors, true)
}

#[derive(PartialEq, Eq)]
enum InspectionMedia {
    Complete,
    Omitted,
    WithLinks,
}

fn unpack_archive(
    ipa_path: &Path,
    dest_dir: &Path,
    inspect_only: bool,
) -> Result<(PathBuf, InspectionMedia), QlError> {
    let file = File::open(ipa_path).map_err(|e| {
        QlError::new(
            ErrorCode::IpaCorruptArchive,
            format!("failed to open IPA {}: {e}", ipa_path.display()),
            false,
        )
    })?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(|e| {
        QlError::new(
            ErrorCode::IpaCorruptArchive,
            format!("invalid ZIP archive: {e}"),
            false,
        )
    })?;

    if archive.len() > MAX_IPA_ENTRIES {
        return Err(QlError::new(
            ErrorCode::IpaCorruptArchive,
            "IPA has too many ZIP entries",
            false,
        ));
    }

    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dest_dir)
        .map_err(io_err)?;
    if !std::fs::symlink_metadata(dest_dir)
        .map_err(io_err)?
        .is_dir()
        || std::fs::read_dir(dest_dir)
            .map_err(io_err)?
            .next()
            .is_some()
    {
        return Err(unsafe_archive_link(
            "IPA extraction requires an empty destination directory",
        ));
    }

    let mut total_written: u64 = 0;
    let mut total_compressed: u64 = 0;
    let mut links = Vec::new();
    let mut omitted_media = false;
    let mut created_dirs = HashSet::new();
    let mut buf = [0u8; 64 * 1024];

    for i in 0..archive.len() {
        let options = ZipReadOptions::new().enforce_header_consistency(true);
        let mut entry = archive.by_index_with_options(i, options).map_err(|e| {
            QlError::new(
                ErrorCode::IpaCorruptArchive,
                format!("corrupt zip entry {i}: {e}"),
                false,
            )
        })?;
        validate_archive_entry(entry.compressed_size(), entry.size())?;
        total_compressed = total_compressed.saturating_add(entry.compressed_size());
        let raw_name = entry
            .name()
            .map_err(|error| {
                QlError::new(
                    ErrorCode::IpaCorruptArchive,
                    format!("invalid ZIP entry name: {error}"),
                    false,
                )
            })?
            .into_owned();
        let rel = sanitize_relative_path(&raw_name)?;
        if rel.as_os_str().is_empty() {
            if entry.is_dir() {
                continue;
            }
            return Err(unsafe_archive_link("archive file entry has an empty path"));
        }
        let out_path = dest_dir.join(&rel);

        let directory = if entry.is_dir() {
            Some(out_path.as_path())
        } else {
            out_path.parent()
        };
        // Entries often share a parent. Cache directories created in this extraction;
        // archive symlinks are still installed only after all real entries are written.
        if let Some(directory) = directory
            && !created_dirs.contains(directory)
        {
            std::fs::create_dir_all(directory).map_err(io_err)?;
            created_dirs.insert(directory.to_owned());
        }
        if entry.is_dir() {
            continue;
        }

        if entry.is_symlink() {
            let mut value = String::new();
            entry
                .by_ref()
                .take(4097)
                .read_to_string(&mut value)
                .map_err(io_err)?;
            if value.len() > 4096 {
                return Err(unsafe_archive_link("archive symlink target is too long"));
            }
            let target = PathBuf::from(value);
            confined_link_target(&rel, &target)?;
            links.push((out_path, target));
            continue;
        }

        let mut out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out_path)
            .map_err(io_err)?;
        let media_file = inspect_only
            && entry.size() >= MIN_RATIO_CHECK_BYTES
            && rel
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(str::is_ascii)
            && rel
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ["mp4", "mov", "m4v", "mp3", "m4a", "flac"]
                        .iter()
                        .any(|media| ext.eq_ignore_ascii_case(media))
                });
        // Preflight reads only direct bundle files and root artwork. Keep
        // placeholders for collision checks and still consume every byte for CRC.
        let nested_resource = inspect_only
            && entry.size() >= MIN_RATIO_CHECK_BYTES
            && rel.components().count() >= 4
            && rel.parent().and_then(Path::extension).is_none_or(|ext| {
                !ext.eq_ignore_ascii_case("app") && !ext.eq_ignore_ascii_case("appex")
            });
        let discard = media_file || nested_resource;
        omitted_media |= discard;
        loop {
            let n = entry.read(&mut buf).map_err(|e| {
                QlError::new(
                    ErrorCode::IpaCorruptArchive,
                    format!("failed decompressing {raw_name}: {e}"),
                    false,
                )
            })?;
            if n == 0 {
                break;
            }
            total_written = total_written.saturating_add(n as u64);
            if total_written > MAX_UNPACKED_BYTES
                || (total_written >= MIN_RATIO_CHECK_BYTES
                    && total_written > total_compressed.saturating_mul(MAX_COMPRESSION_RATIO))
            {
                return Err(QlError::new(
                    ErrorCode::IpaCorruptArchive,
                    "IPA exceeds maximum safe unpacked size or compression ratio limit (possible zip bomb)",
                    false,
                ));
            }
            if !discard {
                out_file.write_all(&buf[..n]).map_err(io_err)?;
            }
        }

        if let Some(mode) = entry.unix_mode() {
            // Patching and signing rewrite files in place, so the owner keeps access.
            out_file
                .set_permissions(std::fs::Permissions::from_mode(mode & 0o777 | 0o600))
                .map_err(io_err)?;
        }
    }

    // Write symlinks after all real files and directories. No archive file write
    // can traverse a link installed from the archive.
    let media = if !omitted_media {
        InspectionMedia::Complete
    } else if links.is_empty() {
        InspectionMedia::Omitted
    } else {
        InspectionMedia::WithLinks
    };
    let mut created_links: Vec<PathBuf> = Vec::with_capacity(links.len());
    for (path, target) in &links {
        if let Err(err) = symlink(target, path) {
            remove_created_links(&created_links);
            return Err(io_err(err));
        }
        created_links.push(path.clone());
    }
    let unpacked = match dest_dir.canonicalize() {
        Ok(dir) => dir,
        Err(err) => {
            remove_created_links(&created_links);
            return Err(io_err(err));
        }
    };
    for (path, target) in &links {
        let valid = match path.canonicalize() {
            Ok(resolved) => resolved.starts_with(&unpacked),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => path
                .parent()
                .and_then(|parent| parent.canonicalize().ok())
                .is_some_and(|parent_canon| {
                    resolve_inside_root(&unpacked, &parent_canon, target, 0).is_some()
                }),
            Err(_) => false,
        };
        if !valid {
            remove_created_links(&created_links);
            return Err(unsafe_archive_link(
                "archive symlink does not resolve inside the unpacked IPA",
            ));
        }
    }

    Ok((find_app_bundle(dest_dir)?, media))
}

fn remove_created_links(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

fn resolve_inside_root(unpacked: &Path, base: &Path, target: &Path, depth: u8) -> Option<PathBuf> {
    if depth > 16 || !base.starts_with(unpacked) {
        return None;
    }
    let mut cur = base.to_path_buf();
    for part in target.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if cur == unpacked || !cur.pop() || !cur.starts_with(unpacked) {
                    return None;
                }
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if cur
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    if let Ok(canon) = cur.canonicalize() {
                        if !canon.starts_with(unpacked) {
                            return None;
                        }
                        cur = canon;
                    } else {
                        let sub_target = std::fs::read_link(&cur).ok()?;
                        let parent = cur.parent()?;
                        cur = resolve_inside_root(unpacked, parent, &sub_target, depth + 1)?;
                    }
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    cur.starts_with(unpacked).then_some(cur)
}

fn confined_link_target(link: &Path, target: &Path) -> Result<(), QlError> {
    let mut depth = link.components().count().saturating_sub(1);
    if target.as_os_str().is_empty() || target.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(unsafe_archive_link("invalid archive symlink target"));
    }
    for part in target.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => {
                return Err(unsafe_archive_link(
                    "archive symlink points outside the IPA",
                ));
            }
        }
    }
    Ok(())
}

fn unsafe_archive_link(message: &str) -> QlError {
    QlError::new(ErrorCode::IpaPathTraversalBlocked, message, false)
}

fn write_zip_symlink<W: Write + Seek>(
    writer: &mut ZipWriter<W>,
    root: &Path,
    link: &Path,
    relative: &Path,
    name: &str,
) -> Result<(), QlError> {
    let target = std::fs::read_link(link).map_err(io_err)?;
    confined_link_target(relative, &target)?;
    let canonical_root = root.canonicalize().map_err(io_err)?;
    let link_ok = match link.canonicalize() {
        Ok(dest) => dest.starts_with(&canonical_root),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => link
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .is_some_and(|parent_canon| {
                resolve_inside_root(&canonical_root, &parent_canon, &target, 0).is_some()
            }),
        Err(_) => false,
    };
    if !link_ok {
        return Err(unsafe_archive_link("cannot pack a symlink outside the IPA"));
    }
    let target = target
        .to_str()
        .ok_or_else(|| unsafe_archive_link("invalid symlink target encoding"))?;
    writer
        .add_symlink(name, target, SimpleFileOptions::default())
        .map_err(zip_err)
}

/// Repacks `unpacked_dir` (containing `Payload/<App>.app`) into a `.ipa` file,
/// preserving Unix executable permissions.
pub fn pack_ipa(unpacked_dir: &Path, out_ipa: &Path) -> Result<(), QlError> {
    let parent = out_ipa
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(io_err)?;

    // Publish through a sibling temporary file so a failed pack never truncates an
    // existing export. The final rename is atomic on the same filesystem.
    let temporary = tempfile::Builder::new()
        .prefix(".ql-pack-")
        .tempfile_in(parent)
        .map_err(io_err)?;
    let out_ipa_canon = std::fs::canonicalize(out_ipa).ok();
    let temporary_canon = temporary.path().canonicalize().ok();
    let staging_canon = unpacked_dir.canonicalize().ok();
    let needs_canonical_check = [out_ipa_canon.as_ref(), temporary_canon.as_ref()]
        .into_iter()
        .flatten()
        .any(|path| {
            staging_canon
                .as_ref()
                .is_some_and(|root| path.starts_with(root))
        });
    let out_file = temporary.reopen().map_err(io_err)?;
    let buffered = BufWriter::with_capacity(256 * 1024, out_file);
    let mut writer = ZipWriter::new(buffered);

    for entry in WalkDir::new(unpacked_dir) {
        let entry = entry.map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("walkdir error while packing IPA: {e}"),
                false,
            )
        })?;
        let path = entry.path();
        if path == unpacked_dir || path == out_ipa || path == temporary.path() {
            continue;
        }
        if needs_canonical_check {
            let canonical = std::fs::canonicalize(path).ok();
            if canonical.is_some() && (canonical == out_ipa_canon || canonical == temporary_canon) {
                continue;
            }
        }
        let rel = path.strip_prefix(unpacked_dir).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("strip_prefix error: {e}"),
                false,
            )
        })?;
        let name = rel.to_string_lossy().replace('\\', "/");

        if entry.file_type().is_symlink() {
            write_zip_symlink(&mut writer, unpacked_dir, path, rel, &name)?;
        } else if entry.file_type().is_dir() {
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer
                .add_directory(format!("{name}/"), opts)
                .map_err(zip_err)?;
        } else if entry.file_type().is_file() {
            write_disk_file(&mut writer, path, &name, entry.metadata().ok().as_ref())?;
        }
    }

    let mut inner = writer.finish().map_err(zip_err)?;
    inner.flush().map_err(io_err)?;
    inner.get_ref().sync_all().map_err(io_err)?;
    drop(inner);
    temporary.persist(out_ipa).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("cannot publish IPA export: {}", e.error),
            false,
        )
    })?;
    // Durability of the directory entry is best-effort: the export itself is already
    // complete and atomically visible.
    let _ = File::open(parent).and_then(|dir| dir.sync_all());
    Ok(())
}

fn compression_for_path(path: &Path) -> (CompressionMethod, Option<i64>) {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some(
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "heic" | "car" | "mp3" | "mp4" | "m4a"
            | "m4v" | "aac" | "mov" | "ogg" | "opus" | "flac" | "zip" | "gz" | "bz2" | "xz" | "zst"
            | "woff" | "woff2" | "pdf" | "ipa",
        ) => (CompressionMethod::Stored, None),
        _ => (CompressionMethod::Deflated, Some(1)),
    }
}

struct WindowedChunkSink {
    base_offset: u64,
    buf: Vec<u8>,
    pos: u64,
    chunk_size: usize,
    raw_streaming: Arc<AtomicBool>,
    on_chunk: Box<dyn FnMut(Vec<u8>) -> std::io::Result<()> + Send>,
}

impl WindowedChunkSink {
    fn new<F>(chunk_size: usize, raw_streaming: Arc<AtomicBool>, on_chunk: F) -> Self
    where
        F: FnMut(Vec<u8>) -> std::io::Result<()> + Send + 'static,
    {
        Self {
            base_offset: 0,
            buf: Vec::new(),
            pos: 0,
            chunk_size: chunk_size.max(4096),
            raw_streaming,
            on_chunk: Box::new(on_chunk),
        }
    }

    fn drain_full_chunks(&mut self) -> std::io::Result<()> {
        if self.pos != self.base_offset + self.buf.len() as u64 {
            return Ok(());
        }
        let total_drain = (self.buf.len() / self.chunk_size) * self.chunk_size;
        if total_drain == 0 {
            return Ok(());
        }
        let remainder = self.buf.split_off(total_drain);
        let ready = std::mem::replace(&mut self.buf, remainder);
        self.base_offset += total_drain as u64;
        if ready.len() == self.chunk_size {
            return (self.on_chunk)(ready);
        }
        for slice in ready.chunks(self.chunk_size) {
            (self.on_chunk)(slice.to_vec())?;
        }
        Ok(())
    }

    fn finish_flush(mut self) -> std::io::Result<u64> {
        let total = self.base_offset + self.buf.len() as u64;
        if !self.buf.is_empty() {
            let remaining = std::mem::take(&mut self.buf);
            if remaining.len() <= self.chunk_size {
                (self.on_chunk)(remaining)?;
                return Ok(total);
            }
            for slice in remaining.chunks(self.chunk_size) {
                (self.on_chunk)(slice.to_vec())?;
            }
            self.base_offset = total;
        }
        Ok(total)
    }
}

impl Read for WindowedChunkSink {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "WindowedChunkSink is write-only",
        ))
    }
}

impl Write for WindowedChunkSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let rel_u64 = self
            .pos
            .checked_sub(self.base_offset)
            .ok_or_else(|| std::io::Error::other("streaming zip cursor behind base offset"))?;
        let rel = usize::try_from(rel_u64).map_err(std::io::Error::other)?;
        let end = rel
            .checked_add(data.len())
            .ok_or_else(|| std::io::Error::other("streaming zip buffer overflow"))?;
        if end > self.buf.len() {
            self.buf.resize(end, 0);
        }
        self.buf[rel..end].copy_from_slice(data);
        self.pos += data.len() as u64;
        if self.raw_streaming.load(Ordering::Relaxed) && self.buf.len() >= self.chunk_size {
            self.drain_full_chunks()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.drain_full_chunks()
    }
}

impl Seek for WindowedChunkSink {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let end_offset = self.base_offset + self.buf.len() as u64;
        let target: i128 = match from {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::End(delta) => i128::from(end_offset) + i128::from(delta),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
        };
        if target < i128::from(self.base_offset) {
            return Err(std::io::Error::other(format!(
                "streaming zip attempted seek to {target} before flushed base_offset {}",
                self.base_offset
            )));
        }
        let target_u64 = u64::try_from(target).map_err(std::io::Error::other)?;
        self.pos = target_u64;
        Ok(self.pos)
    }
}

/// Streaming `.ipa` ZIP writer that emits fixed-size chunks progressively as entries complete.
///
/// Designed for concurrent Dynamic Upload:
/// 1. Phase 1 (`write_static_files`) streams immutable static assets via `raw_copy_file` while
///    Apple Auth & inside-out code signing run concurrently.
/// 2. Phase 2 (`write_remaining_bundle_files`) appends all freshly signed / modified files.
/// 3. `finish` emits the ZIP Central Directory + EOCD and flushes the final tail bytes.
pub struct StreamingIpaWriter {
    writer: ZipWriter<WindowedChunkSink>,
    raw_streaming: Arc<AtomicBool>,
    added_dirs: HashSet<String>,
    written_entries: HashSet<String>,
    app_folder_name: String,
}

impl StreamingIpaWriter {
    pub fn new<F>(app_folder_name: String, chunk_size: usize, on_chunk: F) -> Result<Self, QlError>
    where
        F: FnMut(Vec<u8>) -> std::io::Result<()> + Send + 'static,
    {
        let raw_streaming = Arc::new(AtomicBool::new(false));
        let sink = WindowedChunkSink::new(chunk_size, Arc::clone(&raw_streaming), on_chunk);
        let mut writer = ZipWriter::new(sink);
        writer.set_flush_on_finish_file(true);

        let mut this = Self {
            writer,
            raw_streaming,
            added_dirs: HashSet::new(),
            written_entries: HashSet::new(),
            app_folder_name,
        };
        this.ensure_dir("Payload/")?;
        let app_root = format!("Payload/{}/", this.app_folder_name);
        this.ensure_dir(&app_root)?;
        Ok(this)
    }

    fn ensure_dir(&mut self, zip_dir: &str) -> Result<(), QlError> {
        let trimmed = zip_dir.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut accum = String::new();
        for seg in trimmed.split('/').filter(|s| !s.is_empty()) {
            accum.push_str(seg);
            accum.push('/');
            if self.added_dirs.insert(accum.clone()) {
                let opts =
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
                self.writer.add_directory(&accum, opts).map_err(zip_err)?;
            }
        }
        Ok(())
    }

    fn ensure_parent_dirs(&mut self, zip_file_path: &str) -> Result<(), QlError> {
        if let Some(idx) = zip_file_path.rfind('/') {
            let parent = &zip_file_path[..=idx];
            self.ensure_dir(parent)?;
        }
        Ok(())
    }

    /// Streams immutable static assets from `original_ipa` (zero recompression via `raw_copy_file`)
    /// with automatic disk fallback for any entry missing or modified on disk.
    pub fn write_static_files(
        &mut self,
        original_ipa: &Path,
        app_dir: &Path,
        static_rel_files: &[PathBuf],
    ) -> Result<usize, QlError> {
        let mut src_archive = File::open(original_ipa)
            .ok()
            .and_then(|f| ZipArchive::new(f).ok());
        let mut count = 0usize;
        let mut disk_fallbacks = Vec::new();

        for rel in static_rel_files {
            let local_path = app_dir.join(rel);
            let Ok(meta) = std::fs::symlink_metadata(&local_path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let rel_unix = rel.to_string_lossy().replace('\\', "/");
            let zip_name = format!("Payload/{}/{rel_unix}", self.app_folder_name);
            if !self.written_entries.insert(zip_name.clone()) {
                continue;
            }
            self.ensure_parent_dirs(&zip_name)?;

            let copied = if let Some(archive) = src_archive.as_mut()
                && let Ok(src_file) = archive.by_name(&zip_name)
                && !src_file.is_dir()
                && !src_file.is_symlink()
                && !src_file.encrypted()
                && matches!(
                    src_file.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                )
                && src_file.size() == meta.len()
            {
                self.raw_streaming.store(true, Ordering::Relaxed);
                let res = self.writer.raw_copy_file(src_file);
                self.raw_streaming.store(false, Ordering::Relaxed);
                res.map_err(zip_err)?;
                true
            } else {
                false
            };

            if copied {
                count += 1;
            } else {
                disk_fallbacks.push((local_path, zip_name, meta));
            }
        }

        // Write disk fallbacks after raw_copy_file entries so no un-finalized
        // start_file header exists while raw_streaming triggers chunk drains.
        for (local_path, zip_name, meta) in disk_fallbacks {
            write_disk_file(&mut self.writer, &local_path, &zip_name, Some(&meta))?;
            count += 1;
        }

        Ok(count)
    }

    /// Appends all bundle directories and files inside `app_dir` not already written in Phase 1.
    pub fn write_remaining_bundle_files(&mut self, app_dir: &Path) -> Result<usize, QlError> {
        let mut count = 0usize;
        for entry in WalkDir::new(app_dir) {
            let entry = entry.map_err(|e| {
                QlError::new(
                    ErrorCode::Internal,
                    format!("walkdir error while streaming IPA delta: {e}"),
                    false,
                )
            })?;
            let path = entry.path();
            if path == app_dir {
                continue;
            }
            let rel = path.strip_prefix(app_dir).map_err(|e| {
                QlError::new(
                    ErrorCode::Internal,
                    format!("strip_prefix error: {e}"),
                    false,
                )
            })?;
            let rel_unix = rel.to_string_lossy().replace('\\', "/");

            if entry.file_type().is_symlink() {
                let zip_name = format!("Payload/{}/{rel_unix}", self.app_folder_name);
                if self.written_entries.insert(zip_name.clone()) {
                    self.ensure_parent_dirs(&zip_name)?;
                    write_zip_symlink(&mut self.writer, app_dir, path, rel, &zip_name)?;
                    count += 1;
                }
            } else if entry.file_type().is_dir() {
                let zip_dir = format!("Payload/{}/{rel_unix}/", self.app_folder_name);
                self.ensure_dir(&zip_dir)?;
            } else if entry.file_type().is_file() {
                let zip_name = format!("Payload/{}/{rel_unix}", self.app_folder_name);
                if !self.written_entries.insert(zip_name.clone()) {
                    continue;
                }
                self.ensure_parent_dirs(&zip_name)?;
                let meta = entry.metadata().map_err(|e| {
                    QlError::new(
                        ErrorCode::Internal,
                        format!("metadata error for {}: {e}", path.display()),
                        false,
                    )
                })?;
                write_disk_file(&mut self.writer, path, &zip_name, Some(&meta))?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// Writes the ZIP Central Directory + EOCD and flushes all remaining bytes.
    pub fn finish(self) -> Result<u64, QlError> {
        let sink = self.writer.finish().map_err(zip_err)?;
        sink.finish_flush().map_err(io_err)
    }
}

fn write_disk_file<W: Write + Seek>(
    writer: &mut ZipWriter<W>,
    local_path: &Path,
    zip_name: &str,
    meta: Option<&std::fs::Metadata>,
) -> Result<(), QlError> {
    let mode = meta.map_or(0o644, |m| m.permissions().mode());
    let file_len = meta.map_or(0, std::fs::Metadata::len);
    let (method, level) = compression_for_path(local_path);
    let opts = SimpleFileOptions::default()
        .compression_method(method)
        .compression_level(level)
        .unix_permissions(mode)
        .large_file(file_len >= 4_000_000_000);
    writer.start_file(zip_name, opts).map_err(zip_err)?;
    let mut f = File::open(local_path).map_err(io_err)?;
    if file_len >= 256 * 1024 {
        std::io::copy(&mut BufReader::with_capacity(256 * 1024, f), writer).map_err(io_err)?;
    } else {
        std::io::copy(&mut f, writer).map_err(io_err)?;
    }
    Ok(())
}

/// Validates a relative archive entry path against zip-slip (`..`, root prefix, NUL).
pub fn sanitize_relative_path(raw: &str) -> Result<PathBuf, QlError> {
    if raw.contains('\0') {
        return Err(QlError::new(
            ErrorCode::IpaPathTraversalBlocked,
            "archive entry contains NUL byte",
            false,
        ));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(QlError::new(
                    ErrorCode::IpaPathTraversalBlocked,
                    format!("blocked path traversal entry in archive: {raw}"),
                    false,
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(unsafe_archive_link("empty archive entry name"));
    }
    Ok(clean)
}

/// Locates `Payload/<Name>.app` inside an unpacked IPA directory.
pub fn find_app_bundle(unpacked_dir: &Path) -> Result<PathBuf, QlError> {
    let payload = unpacked_dir.join("Payload");
    let entries = std::fs::read_dir(&payload).map_err(|_| {
        QlError::new(
            ErrorCode::IpaUnsupportedBundle,
            "IPA missing Payload/ directory",
            false,
        )
    })?;
    for entry in entries.flatten() {
        let p = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && p.extension().and_then(|e| e.to_str()) == Some("app")
        {
            return Ok(p);
        }
    }
    Err(QlError::new(
        ErrorCode::IpaUnsupportedBundle,
        "IPA Payload/ contains no .app bundle",
        false,
    ))
}

fn io_err(e: std::io::Error) -> QlError {
    QlError::new(ErrorCode::Internal, format!("I/O error: {e}"), false)
}

fn zip_err(e: zip::result::ZipError) -> QlError {
    QlError::new(
        ErrorCode::IpaCorruptArchive,
        format!("ZIP error: {e}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn large_private_executable_matches_caller_owned_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Demo");
        let mut bytes = crate::tests::synthetic_thin_arm64_macho();
        bytes.resize(2 * 1024 * 1024, 42);
        std::fs::write(&path, &bytes).unwrap();
        let copy = Binary::read(&path, false).unwrap();
        assert!(matches!(copy.0, BinaryStorage::Owned(_)));
        let mapped = Binary::read(&path, true).unwrap();
        assert!(matches!(mapped.0, BinaryStorage::Mapped(_, _)));
        assert_eq!(mapped.as_ref(), copy.as_ref());
        drop(mapped);
        std::fs::write(&path, b"").unwrap();
        assert!(Binary::read(&path, true).unwrap().as_ref().is_empty());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn archive_inspection_matches_full_extraction(
            executable_is_media in any::<bool>(),
            linked_icon in any::<bool>(),
            ignore_preflight in any::<bool>(),
            extra_len in 0usize..2048,
            sentinel in any::<u8>(),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let app = dir.path().join("src/Payload/Demo.app");
            std::fs::create_dir_all(&app).unwrap();
            let executable = if executable_is_media { "Main.MP4" } else { "Main" };
            let info = plist::Dictionary::from_iter([
                ("CFBundleExecutable".to_owned(), plist::Value::String(executable.to_owned())),
                ("CFBundleIdentifier".to_owned(), plist::Value::String("com.example.demo".to_owned())),
            ]);
            plist::Value::Dictionary(info).to_file_xml(app.join("Info.plist")).unwrap();
            let mut macho = crate::tests::synthetic_thin_arm64_macho();
            if executable_is_media {
                macho.resize(MIN_RATIO_CHECK_BYTES as usize + extra_len, sentinel);
            }
            std::fs::write(app.join(executable), macho).unwrap();
            let media = vec![sentinel; MIN_RATIO_CHECK_BYTES as usize + extra_len];
            std::fs::write(app.join("video.mp4"), media).unwrap();
            if linked_icon {
                symlink("video.mp4", app.join("Icon.png")).unwrap();
            }

            let ipa = dir.path().join("fixture.ipa");
            pack_ipa(&dir.path().join("src"), &ipa).unwrap();
            let full = unpack_ipa_safe(&ipa, &dir.path().join("baseline")).unwrap();
            let expected = crate::analyze_app_bundle(&full, ignore_preflight).unwrap();
            prop_assert!(expected.has_arm64);
            prop_assert_eq!(expected.icon_base64.is_some(), linked_icon);
            prop_assert_eq!(inspect_ipa(&ipa, ignore_preflight).unwrap(), expected);
        }
    }

    #[test]
    fn inspection_skips_only_nested_resource_contents_and_preserves_plugin_files() {
        let dir = tempfile::tempdir().unwrap();
        let ipa = dir.path().join("fixture.ipa");
        let mut writer = ZipWriter::new(File::create(&ipa).unwrap());
        let data = vec![7; MIN_RATIO_CHECK_BYTES as usize];
        for name in ["Resources/asset.dat", "PlugIns/Foo.appex/Foo", "Main"] {
            writer
                .start_file(
                    format!("Payload/Demo.app/{name}"),
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .unwrap();
            writer.write_all(&data).unwrap();
        }
        drop(writer.finish().unwrap());
        let (app, _) = unpack_archive(&ipa, &dir.path().join("inspect"), true).unwrap();
        assert_eq!(app.join("Resources/asset.dat").metadata().unwrap().len(), 0);
        for file in ["PlugIns/Foo.appex/Foo", "Main"] {
            assert_eq!(std::fs::read(app.join(file)).unwrap(), data);
        }
        let app = unpack_ipa_safe(&ipa, &dir.path().join("full")).unwrap();
        assert_eq!(
            std::fs::read(app.join("Resources/asset.dat")).unwrap(),
            data
        );
    }

    #[test]
    fn inspection_still_checks_crc_of_unmaterialized_media() {
        let dir = tempfile::tempdir().unwrap();
        let ipa = dir.path().join("fixture.ipa");
        let mut writer = ZipWriter::new(File::create(&ipa).unwrap());
        let name = "Payload/Demo.app/video.mp4";
        writer
            .start_file(
                name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        writer
            .write_all(&vec![b'a'; MIN_RATIO_CHECK_BYTES as usize])
            .unwrap();
        drop(writer.finish().unwrap());
        let mut archive = ZipArchive::new(File::open(&ipa).unwrap()).unwrap();
        let offset = archive.by_name(name).unwrap().data_start().unwrap();
        let mut output = OpenOptions::new().write(true).open(&ipa).unwrap();
        output.seek(SeekFrom::Start(offset + 512)).unwrap();
        output.write_all(b"b").unwrap();
        drop(output);
        assert_eq!(
            inspect_ipa(&ipa, false).unwrap_err().code,
            ErrorCode::IpaCorruptArchive
        );
    }

    #[test]
    fn sanitize_blocks_zip_slip_and_absolute_paths() {
        for path in ["", ".", "./", "././"] {
            assert!(sanitize_relative_path(path).is_err());
        }
        assert!(sanitize_relative_path("Payload/App.app/Info.plist").is_ok());
        assert_eq!(
            sanitize_relative_path("../evil.dylib").unwrap_err().code,
            ErrorCode::IpaPathTraversalBlocked
        );
        assert_eq!(
            sanitize_relative_path("/etc/passwd").unwrap_err().code,
            ErrorCode::IpaPathTraversalBlocked
        );
    }

    #[test]
    fn pack_ipa_skips_output_file_inside_source_dir() {
        let dir = std::env::temp_dir().join(format!("ql-pack-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = dir.join("Payload/Demo.app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("Info.plist"), b"<plist/>").unwrap();

        let out_ipa = dir.join("signed_output.ipa");
        pack_ipa(&dir, &out_ipa).unwrap();

        let file = File::open(&out_ipa).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut names = Vec::new();
        for i in 0..archive.len() {
            names.push(archive.by_index(i).unwrap().name().unwrap().into_owned());
        }
        assert!(names.iter().any(|n| n == "Payload/Demo.app/Info.plist"));
        assert!(!names.iter().any(|n| n.contains("signed_output.ipa")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_ipa_writer_produces_valid_zip_from_raw_static_and_mutated_delta_files() {
        let base = std::env::temp_dir().join(format!("ql-stream-zip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let app = src_dir.join("Payload/Demo.app");
        std::fs::create_dir_all(app.join("en.lproj")).unwrap();

        let big_asset: Vec<u8> = (0..(300 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(app.join("Assets.car"), &big_asset).unwrap();
        std::fs::write(app.join("icon.png"), b"\x89PNG\r\n\x1a\nfake-png").unwrap();
        std::fs::write(app.join("en.lproj/Localizable.strings"), b"\"k\"=\"v\";").unwrap();
        std::fs::write(app.join("Info.plist"), b"<plist>old</plist>").unwrap();
        let bin_path = app.join("Demo");
        std::fs::write(&bin_path, b"\xcf\xfa\xed\xfemacho-old").unwrap();
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let orig_ipa = base.join("orig.ipa");
        pack_ipa(&src_dir, &orig_ipa).unwrap();

        let unpacked = base.join("unpacked");
        let unpacked_app = unpack_ipa_safe(&orig_ipa, &unpacked).unwrap();

        let chunks = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
        let chunks_cb = Arc::clone(&chunks);
        let mut stream = StreamingIpaWriter::new("Demo.app".to_owned(), 64 * 1024, move |chunk| {
            chunks_cb.lock().unwrap().push(chunk);
            Ok(())
        })
        .unwrap();

        let static_files = vec![
            PathBuf::from("Assets.car"),
            PathBuf::from("icon.png"),
            PathBuf::from("en.lproj/Localizable.strings"),
        ];
        let written_static = stream
            .write_static_files(&orig_ipa, &unpacked_app, &static_files)
            .unwrap();
        assert_eq!(written_static, 3);
        assert!(
            !chunks.lock().unwrap().is_empty(),
            "chunks should already be emitted during Phase 1 before Phase 2 starts"
        );

        // Simulate signing mutations after Phase 1
        std::fs::write(unpacked_app.join("Info.plist"), b"<plist>signed</plist>").unwrap();
        std::fs::write(unpacked_app.join("Demo"), b"\xcf\xfa\xed\xfemacho-signed").unwrap();
        std::fs::set_permissions(
            unpacked_app.join("Demo"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::create_dir_all(unpacked_app.join("_CodeSignature")).unwrap();
        std::fs::write(
            unpacked_app.join("_CodeSignature/CodeResources"),
            b"<plist>sig</plist>",
        )
        .unwrap();

        let written_delta = stream.write_remaining_bundle_files(&unpacked_app).unwrap();
        assert_eq!(written_delta, 3);
        let total_bytes = stream.finish().unwrap();

        let assembled: Vec<u8> = chunks
            .lock()
            .unwrap()
            .iter()
            .flat_map(|c| c.iter().copied())
            .collect();
        assert_eq!(assembled.len() as u64, total_bytes);

        let mut archive = ZipArchive::new(std::io::Cursor::new(assembled)).unwrap();
        let mut read_entry = |name: &str| -> (Vec<u8>, Option<u32>) {
            let mut f = archive.by_name(name).unwrap();
            let mode = f.unix_mode();
            let mut out = Vec::new();
            f.read_to_end(&mut out).unwrap();
            (out, mode)
        };

        assert_eq!(read_entry("Payload/Demo.app/Assets.car").0, big_asset);
        assert_eq!(
            read_entry("Payload/Demo.app/icon.png").0,
            b"\x89PNG\r\n\x1a\nfake-png"
        );
        assert_eq!(
            read_entry("Payload/Demo.app/en.lproj/Localizable.strings").0,
            b"\"k\"=\"v\";"
        );
        assert_eq!(
            read_entry("Payload/Demo.app/Info.plist").0,
            b"<plist>signed</plist>"
        );
        assert_eq!(
            read_entry("Payload/Demo.app/_CodeSignature/CodeResources").0,
            b"<plist>sig</plist>"
        );
        let (bin_bytes, bin_mode) = read_entry("Payload/Demo.app/Demo");
        assert_eq!(bin_bytes, b"\xcf\xfa\xed\xfemacho-signed");
        assert_eq!(bin_mode.unwrap_or(0) & 0o777, 0o755);
        drop(archive);

        let streamed_ipa = base.join("streamed.ipa");
        std::fs::write(
            &streamed_ipa,
            chunks
                .lock()
                .unwrap()
                .iter()
                .flat_map(|c| c.iter().copied())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let re_unpacked = unpack_ipa_safe(&streamed_ipa, &base.join("re_unpacked")).unwrap();
        assert_eq!(
            std::fs::read(re_unpacked.join("Assets.car")).unwrap(),
            big_asset
        );
        assert_eq!(
            std::fs::read(re_unpacked.join("Info.plist")).unwrap(),
            b"<plist>signed</plist>"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn streaming_ipa_writer_handles_disk_fallback_followed_by_raw_copy() {
        let base = std::env::temp_dir().join(format!("ql-stream-mix-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let app = src_dir.join("Payload/Demo.app");
        std::fs::create_dir_all(&app).unwrap();

        let big_raw: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 241) as u8).collect();
        std::fs::write(app.join("raw.car"), &big_raw).unwrap();
        let big_modified: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 199) as u8).collect();
        std::fs::write(app.join("mod.dat"), vec![0u8; 64]).unwrap();
        std::fs::write(app.join("Info.plist"), b"<plist/>").unwrap();

        let orig_ipa = base.join("orig.ipa");
        pack_ipa(&src_dir, &orig_ipa).unwrap();

        let unpacked = base.join("unpacked");
        let unpacked_app = unpack_ipa_safe(&orig_ipa, &unpacked).unwrap();
        // Change mod.dat on disk so it hits the disk fallback path before raw.car.
        std::fs::write(unpacked_app.join("mod.dat"), &big_modified).unwrap();

        let chunks = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
        let chunks_cb = Arc::clone(&chunks);
        let mut stream = StreamingIpaWriter::new("Demo.app".to_owned(), 8192, move |chunk| {
            chunks_cb.lock().unwrap().push(chunk);
            Ok(())
        })
        .unwrap();

        let static_files = vec![PathBuf::from("mod.dat"), PathBuf::from("raw.car")];
        assert_eq!(
            stream
                .write_static_files(&orig_ipa, &unpacked_app, &static_files)
                .unwrap(),
            2
        );
        stream.write_remaining_bundle_files(&unpacked_app).unwrap();
        stream.finish().unwrap();

        let out_ipa = base.join("mixed.ipa");
        std::fs::write(
            &out_ipa,
            chunks
                .lock()
                .unwrap()
                .iter()
                .flat_map(|c| c.iter().copied())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let verified = unpack_ipa_safe(&out_ipa, &base.join("verify")).unwrap();
        assert_eq!(
            std::fs::read(verified.join("mod.dat")).unwrap(),
            big_modified
        );
        assert_eq!(std::fs::read(verified.join("raw.car")).unwrap(), big_raw);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn streaming_ipa_writer_aborts_immediately_when_chunk_callback_errors() {
        let base =
            std::env::temp_dir().join(format!("ql-stream-abort-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("Demo.app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("blob.bin"), vec![0xABu8; 128 * 1024]).unwrap();

        let mut stream = StreamingIpaWriter::new("Demo.app".to_owned(), 4096, |_chunk| {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "cancelled",
            ))
        })
        .unwrap();

        let res = stream
            .write_static_files(
                &base.join("missing.ipa"),
                &app,
                &[PathBuf::from("blob.bin")],
            )
            .and_then(|_| stream.finish());
        assert!(res.is_err());

        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn compression_budget_accepts_small_and_stored_entries() {
        assert!(validate_archive_entry(20, 100).is_ok());
        assert!(validate_archive_entry(200 * 1024 * 1024, 200 * 1024 * 1024).is_ok());
        assert!(validate_archive_entry(1, MAX_UNPACKED_BYTES + 1).is_err());
        assert!(validate_archive_entry(10_000, 10 * 1024 * 1024).is_err());
    }
    #[test]
    fn pack_and_unpack_preserve_confined_framework_links() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input");
        let framework = input.join("Payload/Fixture.app/Frameworks/Fixture.framework");
        std::fs::create_dir_all(framework.join("Versions/A")).unwrap();
        std::fs::write(framework.join("Versions/A/Fixture"), b"fixture").unwrap();
        symlink("A", framework.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Fixture", framework.join("Fixture")).unwrap();
        symlink("Versions/Current/MissingHeader", framework.join("Dangling")).unwrap();
        let path = root.path().join("bundle.ipa");
        pack_ipa(&input, &path).unwrap();
        let app = unpack_ipa_safe(&path, &root.path().join("unpacked")).unwrap();
        let link = app.join("Frameworks/Fixture.framework/Fixture");
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read(link).unwrap(), b"fixture");
        let dangling = app.join("Frameworks/Fixture.framework/Dangling");
        assert!(dangling.symlink_metadata().unwrap().is_symlink());
    }

    #[test]
    fn unpack_rejects_cumulative_zip_bomb_split_across_small_entries() {
        let root = tempfile::tempdir().unwrap();
        let ipa = root.path().join("bomb.ipa");
        let mut writer = ZipWriter::new(File::create(&ipa).unwrap());
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(9));
        let chunk = vec![0u8; 400 * 1024];
        for idx in 0..4 {
            writer
                .start_file(format!("Payload/Demo.app/zero-{idx}.bin"), opts)
                .unwrap();
            writer.write_all(&chunk).unwrap();
        }
        writer.finish().unwrap();

        let err = unpack_ipa_safe(&ipa, &root.path().join("out")).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaCorruptArchive);
    }

    #[test]
    fn unpack_rejects_empty_non_dir_path_and_cleans_bad_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let ipa = root.path().join("empty.ipa");
        let mut writer = ZipWriter::new(File::create(&ipa).unwrap());
        writer
            .start_file(".", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"evil").unwrap();
        writer.finish().unwrap();
        let err = unpack_ipa_safe(&ipa, &root.path().join("out")).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaPathTraversalBlocked);
    }
}
