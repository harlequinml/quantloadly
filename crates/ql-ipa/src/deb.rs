//! Extract tweak libraries without executing an archive utility.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use bzip2::read::BzDecoder;
use flate2::read::MultiGzDecoder;
use ql_types::{ErrorCode, QlError};
use xz2::{read::XzDecoder, stream::Stream};

use crate::archive::sanitize_relative_path;

const MAX_DEB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TAR_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DECODER_MEMORY: u64 = 64 * 1024 * 1024;
const MAX_TAR_ENTRIES: usize = 20_000;
const MAX_LINK_TARGET_BYTES: usize = 1024;

pub fn extract_deb_dylibs(deb_path: &Path, frameworks_dir: &Path) -> Result<Vec<String>, QlError> {
    let file = File::open(deb_path).map_err(corrupt_deb)?;
    if file.metadata().map_err(corrupt_deb)?.len() > MAX_DEB_BYTES {
        return Err(corrupt_deb("package exceeds 64 MiB"));
    }

    let mut input = file.take(MAX_DEB_BYTES + 1);
    let mut magic = [0u8; 8];
    input
        .read_exact(&mut magic)
        .map_err(|_| corrupt_deb("not an ar archive"))?;
    if &magic != b"!<arch>\n" {
        return Err(corrupt_deb("not an ar archive"));
    }
    while let Some((name, size)) = next_ar_member(&mut input)? {
        let entry = (&mut input).take(size);
        let reader: Box<dyn Read + '_> = match name.as_slice() {
            b"data.tar" => Box::new(entry),
            b"data.tar.gz" => Box::new(MultiGzDecoder::new(entry)),
            b"data.tar.bz2" => Box::new(BzDecoder::new(entry)),
            b"data.tar.xz" => Box::new(XzDecoder::new_stream(
                entry,
                Stream::new_stream_decoder(MAX_DECODER_MEMORY, 0).map_err(corrupt_deb)?,
            )),
            b"data.tar.lzma" => Box::new(XzDecoder::new_stream(
                entry,
                Stream::new_lzma_decoder(MAX_DECODER_MEMORY).map_err(corrupt_deb)?,
            )),
            b"data.tar.zst" => {
                let mut decoder = zstd::stream::read::Decoder::new(entry).map_err(corrupt_deb)?;
                decoder.window_log_max(26).map_err(corrupt_deb)?;
                Box::new(decoder)
            }
            name if name.starts_with(b"data.tar") => {
                return Err(corrupt_deb("unsupported data archive member"));
            }
            _ => {
                skip_ar_member(&mut input, size)?;
                continue;
            }
        };
        return extract_tar_dylibs(reader, frameworks_dir);
    }
    Err(corrupt_deb("missing data archive"))
}

/// Reads one member header of the outer `ar` container. Debian packages use
/// short member names, so GNU and BSD long-name tables are treated as ordinary
/// members and skipped; the data member is never looked up through them.
fn next_ar_member(input: &mut impl Read) -> Result<Option<(Vec<u8>, u64)>, QlError> {
    let mut header = [0u8; 60];
    let mut filled = 0;
    while filled < header.len() {
        match input.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(corrupt_deb(error)),
        }
    }
    if filled == 0 {
        return Ok(None);
    }
    if filled < header.len() || &header[58..60] != b"`\n" {
        return Err(corrupt_deb("damaged archive member header"));
    }
    let size_field = header[48..58].trim_ascii_end();
    if size_field.is_empty() || !size_field.iter().all(u8::is_ascii_digit) {
        return Err(corrupt_deb("damaged archive member size"));
    }
    let size = size_field
        .iter()
        .fold(0u64, |total, digit| total * 10 + u64::from(digit - b'0'));
    if size > MAX_DEB_BYTES {
        return Err(corrupt_deb("archive member exceeds 64 MiB"));
    }
    let mut name = header[..16].to_vec();
    while name.last() == Some(&b' ') {
        name.pop();
    }
    if name.len() > 1 && name.last() == Some(&b'/') {
        name.pop();
    }
    Ok(Some((name, size)))
}

fn skip_ar_member(input: &mut impl Read, size: u64) -> Result<(), QlError> {
    let skipped = io::copy(&mut input.take(size), &mut io::sink()).map_err(corrupt_deb)?;
    if skipped != size {
        return Err(corrupt_deb("archive ends inside a member"));
    }
    if size % 2 == 1 {
        // Members are padded to an even offset; the last one may omit it.
        io::copy(&mut input.take(1), &mut io::sink()).map_err(corrupt_deb)?;
    }
    Ok(())
}

fn normalized_dylib_mode(raw: u32) -> u32 {
    let masked = (raw & 0o777) & !0o022;
    if (masked & 0o111) == 0 {
        0o755
    } else {
        masked | 0o700
    }
}

fn resolve_confined_symlink_target(entry_path: &Path, target: &str) -> Result<String, QlError> {
    if target.is_empty()
        || target.starts_with('/')
        || target.contains('\\')
        || target.contains('\0')
    {
        return Err(corrupt_deb("unsafe symlink target in .deb"));
    }
    let mut stack: Vec<String> = entry_path
        .parent()
        .into_iter()
        .flat_map(|p| p.components())
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    for component in Path::new(target).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| corrupt_deb("non-UTF8 symlink target component"))?;
                stack.push(s.to_owned());
            }
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(corrupt_deb("symlink escapes archive root"));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(corrupt_deb("absolute symlink target in .deb"));
            }
        }
    }
    let resolved: PathBuf = stack.iter().collect();
    resolved
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| corrupt_deb("invalid symlink target filename"))
}

/// Records which package path provides each top-level item, so two different
/// sources can never be merged or silently overwrite each other.
fn claim_name(
    claimed: &mut HashMap<String, PathBuf>,
    name: &str,
    source: &Path,
) -> Result<(), QlError> {
    match claimed.get(name) {
        Some(existing) if existing != source => Err(corrupt_deb(format!(
            "the package installs two different items named '{name}' ({} and {})",
            existing.display(),
            source.display()
        ))),
        Some(_) => Ok(()),
        None => {
            claimed.insert(name.to_owned(), source.to_path_buf());
            Ok(())
        }
    }
}

/// Checks a symlink inside a `.framework`/`.bundle` without touching the disk:
/// the target must be relative and must stay inside the same bundle.
fn confined_bundle_link(relative_link: &Path, target: &Path) -> Result<PathBuf, QlError> {
    let bytes = target.as_os_str().as_encoded_bytes();
    if bytes.is_empty() || bytes.len() > MAX_LINK_TARGET_BYTES || bytes.contains(&0) {
        return Err(corrupt_deb("invalid symlink target in bundle"));
    }
    let mut depth = relative_link.components().count().saturating_sub(1);
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => {
                return Err(corrupt_deb(format!(
                    "symlink '{}' points outside its bundle",
                    relative_link.display()
                )));
            }
        }
    }
    Ok(target.to_path_buf())
}

/// Compares two staged or installed trees without following links.
fn same_tree(a: &Path, b: &Path) -> io::Result<bool> {
    let (meta_a, meta_b) = (a.symlink_metadata()?, b.symlink_metadata()?);
    let (type_a, type_b) = (meta_a.file_type(), meta_b.file_type());
    if type_a.is_symlink() || type_b.is_symlink() {
        return Ok(type_a.is_symlink()
            && type_b.is_symlink()
            && std::fs::read_link(a)? == std::fs::read_link(b)?);
    }
    if type_a.is_file() && type_b.is_file() {
        if meta_a.len() != meta_b.len() {
            return Ok(false);
        }
        let (mut file_a, mut file_b) = (File::open(a)?, File::open(b)?);
        let (mut buf_a, mut buf_b) = (vec![0; 64 * 1024], vec![0; 64 * 1024]);
        loop {
            let read = file_a.read(&mut buf_a)?;
            if read == 0 {
                return Ok(true);
            }
            file_b.read_exact(&mut buf_b[..read])?;
            if buf_a[..read] != buf_b[..read] {
                return Ok(false);
            }
        }
    }
    if !(type_a.is_dir() && type_b.is_dir()) {
        return Ok(false);
    }
    let names = |dir: &Path| -> io::Result<BTreeSet<std::ffi::OsString>> {
        std::fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    };
    let (names_a, names_b) = (names(a)?, names(b)?);
    if names_a != names_b {
        return Ok(false);
    }
    for name in names_a {
        if !same_tree(&a.join(&name), &b.join(&name))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn extract_tar_dylibs(reader: impl Read, destination: &Path) -> Result<Vec<String>, QlError> {
    let mut tar = tar::Archive::new(reader.take(MAX_TAR_BYTES + 1));
    let mut libraries = Vec::new();
    let mut regular_files = HashSet::new();
    let mut symlinks: Vec<(String, String)> = Vec::new();
    // (staged link, target, staged bundle root)
    let mut bundle_links: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
    let mut claimed: HashMap<String, PathBuf> = HashMap::new();
    let stage = tempfile::tempdir_in(destination).map_err(corrupt_deb)?;
    for (index, entry) in tar.entries().map_err(corrupt_deb)?.enumerate() {
        if index >= MAX_TAR_ENTRIES {
            return Err(corrupt_deb("too many tar entries"));
        }
        let mut entry = entry.map_err(corrupt_deb)?;
        let raw = entry.path().map_err(corrupt_deb)?.into_owned();
        if entry.header().entry_type().is_dir() && raw == Path::new(".") {
            continue;
        }
        let path = sanitize_relative_path(
            raw.to_str()
                .ok_or_else(|| corrupt_deb("invalid UTF-8 path"))?,
        )?;
        // Copy nested resources as a tree. Only top-level tweak libraries
        // are injected. Never follow links while constructing the tree:
        // links are created only after every regular file has been written.
        if let Some(root) = path
            .ancestors()
            .filter(|p| {
                matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("framework" | "bundle")
                )
            })
            .last()
        {
            let name = root
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| corrupt_deb("invalid resource"))?;
            claim_name(&mut claimed, name, root)?;
            let rel = path.strip_prefix(root).map_err(corrupt_deb)?;
            let staged_root = stage.path().join(name);
            let target = staged_root.join(rel);
            let entry_type = entry.header().entry_type();
            if entry_type.is_dir() {
                continue;
            }
            if entry_type.is_symlink() && !rel.as_os_str().is_empty() {
                let link_target = entry
                    .link_name()
                    .map_err(corrupt_deb)?
                    .ok_or_else(|| corrupt_deb("symlink missing target"))?;
                let link_target = confined_bundle_link(rel, &link_target)?;
                bundle_links.push((target, link_target, staged_root));
                continue;
            }
            if !entry_type.is_file() || rel.as_os_str().is_empty() || entry.size() > MAX_DEB_BYTES {
                return Err(corrupt_deb(format!(
                    "unsupported item '{}' in bundle",
                    path.display()
                )));
            }
            std::fs::create_dir_all(
                target
                    .parent()
                    .ok_or_else(|| corrupt_deb("missing parent"))?,
            )
            .map_err(corrupt_deb)?;
            let mut out = File::create_new(&target).map_err(|error| {
                corrupt_deb(format!("cannot write '{}': {error}", path.display()))
            })?;
            if io::copy(&mut entry, &mut out).map_err(corrupt_deb)? != entry.size() {
                return Err(corrupt_deb("short resource"));
            }
            let mode = if entry.header().mode().unwrap_or_default() & 0o111 != 0 {
                0o755
            } else {
                0o644
            };
            std::fs::set_permissions(target, std::fs::Permissions::from_mode(mode))
                .map_err(corrupt_deb)?;
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "dylib") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| corrupt_deb("invalid dylib filename"))?
            .to_owned();
        claim_name(&mut claimed, &name, &path)?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() {
            let target = entry
                .link_name()
                .map_err(corrupt_deb)?
                .ok_or_else(|| corrupt_deb("symlink missing target"))?;
            let target_str = target.to_string_lossy();
            let resolved_target = resolve_confined_symlink_target(&path, &target_str)?;
            symlinks.push((name, resolved_target));
            continue;
        }
        if !entry_type.is_file() {
            return Err(corrupt_deb("a dylib entry must be a regular file"));
        }
        if entry.size() > MAX_DEB_BYTES {
            return Err(corrupt_deb("dylib exceeds 64 MiB"));
        }
        let mode = normalized_dylib_mode(entry.header().mode().unwrap_or(0o755));
        let staged_file = stage.path().join(&name);
        let mut output = File::create_new(&staged_file).map_err(corrupt_deb)?;
        let written = io::copy(&mut entry, &mut output).map_err(corrupt_deb)?;
        if written != entry.size() {
            return Err(corrupt_deb("truncated dylib"));
        }
        std::fs::set_permissions(&staged_file, std::fs::Permissions::from_mode(mode))
            .map_err(corrupt_deb)?;
        regular_files.insert(name.clone());
        libraries.push(name);
    }
    // Read through archive padding and the compression trailer under the same budget.
    let mut remaining = tar.into_inner();
    io::copy(&mut remaining, &mut io::sink()).map_err(corrupt_deb)?;
    if remaining.limit() == 0 {
        return Err(corrupt_deb("decompressed tar exceeds 256 MiB"));
    }
    for (link_name, target_name) in symlinks {
        if link_name == target_name || !regular_files.contains(&target_name) {
            return Err(corrupt_deb("dangling or external dylib symlink"));
        }
        std::os::unix::fs::symlink(&target_name, stage.path().join(&link_name))
            .map_err(corrupt_deb)?;
    }
    // Create every parent as a real directory before any bundle link exists, so
    // no directory creation can pass through a link from the package.
    for (link, _, _) in &bundle_links {
        std::fs::create_dir_all(link.parent().ok_or_else(|| corrupt_deb("missing parent"))?)
            .map_err(corrupt_deb)?;
    }
    for (link, target, _) in &bundle_links {
        std::os::unix::fs::symlink(target, link).map_err(|error| {
            corrupt_deb(format!(
                "cannot create link '{}': {error}",
                link.strip_prefix(stage.path()).unwrap_or(link).display()
            ))
        })?;
    }
    // Follow the links physically only now, inside the private stage, to
    // reject chains that leave the bundle, loops and dangling links.
    for (link, _, root) in &bundle_links {
        let shown = link.strip_prefix(stage.path()).unwrap_or(link).display();
        let root = root.canonicalize().map_err(corrupt_deb)?;
        match link.canonicalize() {
            Ok(resolved) if resolved.starts_with(&root) => {}
            Ok(_) => {
                return Err(corrupt_deb(format!(
                    "symlink '{shown}' points outside its bundle"
                )));
            }
            Err(_) => {
                return Err(corrupt_deb(format!(
                    "symlink '{shown}' is dangling or forms a loop"
                )));
            }
        }
    }
    let mut install = Vec::new();
    for item in std::fs::read_dir(stage.path()).map_err(corrupt_deb)? {
        let item = item.map_err(corrupt_deb)?;
        let path = destination.join(item.file_name());
        match path.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => install.push(item),
            Err(error) => return Err(corrupt_deb(error)),
            // The same package applied twice: keep the identical copy.
            Ok(_) if same_tree(&item.path(), &path).map_err(corrupt_deb)? => {}
            Ok(_) => {
                return Err(corrupt_deb(format!(
                    "'{}' already exists in the app and differs from the package's copy",
                    item.file_name().to_string_lossy()
                )));
            }
        }
    }
    for item in install {
        std::fs::rename(item.path(), destination.join(item.file_name())).map_err(corrupt_deb)?;
    }

    Ok(libraries)
}

fn corrupt_deb(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::IpaCorruptArchive,
        format!("Invalid .deb: {error}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn extract_bytes(bytes: &[u8], destination: &Path) -> Result<Vec<String>, QlError> {
        let file = destination.join("raw.deb");
        std::fs::write(&file, bytes).unwrap();
        extract_deb_dylibs(&file, destination)
    }

    #[test]
    fn damaged_ar_headers_are_errors_not_crashes() {
        let dir = tempfile::tempdir().unwrap();
        // Found by the `deb` fuzz target: a GNU long-name index past the end of
        // an empty name table panicked inside the `ar` crate.
        let fuzz_case = include_bytes!("../tests/fixtures/fuzz/deb-gnu-name-index.bin");
        let header = |name: &str, size: &str, magic: &[u8]| {
            let mut bytes = format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}",
                0, 0, 0, 100_644
            )
            .into_bytes();
            bytes.extend_from_slice(magic);
            bytes
        };
        let mut cases: Vec<Vec<u8>> = vec![
            fuzz_case.to_vec(),
            b"!<arch>".to_vec(),
            b"<arch>!\n".to_vec(),
        ];
        for (name, size, magic) in [
            ("/18446", "0", b"`\n".as_slice()),
            ("data.tar", "-1", b"`\n"),
            ("data.tar", "", b"`\n"),
            ("data.tar", "99999999999", b"`\n"),
            ("data.tar", "10", b"XX"),
            ("debian-binary", "4000", b"`\n"),
        ] {
            let mut bytes = b"!<arch>\n".to_vec();
            bytes.extend(header(name, size, magic));
            cases.push(bytes);
        }
        let mut truncated_header = b"!<arch>\n".to_vec();
        truncated_header.extend(&header("data.tar", "1", b"`\n")[..30]);
        cases.push(truncated_header);
        for case in cases {
            let error = extract_bytes(&case, dir.path()).unwrap_err();
            assert_eq!(error.code, ErrorCode::IpaCorruptArchive, "{case:?}");
        }
        let mut empty = b"!<arch>\n".to_vec();
        empty.extend(header("debian-binary", "4", b"`\n"));
        empty.extend(b"2.0\n");
        let error = extract_bytes(&empty, dir.path()).unwrap_err();
        assert!(
            error.message.contains("missing data archive"),
            "{}",
            error.message
        );
    }

    #[test]
    fn reads_gnu_style_member_names_and_odd_padding() {
        let dir = tempfile::tempdir().unwrap();
        let mut payload = Vec::new();
        {
            let mut tar = tar::Builder::new(&mut payload);
            let mut header = tar::Header::new_gnu();
            let dylib = b"\xcf\xfa\xed\xfe";
            header.set_size(dylib.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, "usr/lib/T.dylib", dylib.as_slice())
                .unwrap();
            tar.finish().unwrap();
        }
        let mut bytes = b"!<arch>\n".to_vec();
        for (name, data) in [
            ("debian-binary/", b"2.0\n\n".as_slice()),
            ("control.tar/", b"abc"),
            ("data.tar/", &payload),
        ] {
            bytes.extend(
                format!(
                    "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                    0,
                    0,
                    0,
                    100_644,
                    data.len()
                )
                .into_bytes(),
            );
            bytes.extend_from_slice(data);
            if data.len() % 2 == 1 {
                bytes.push(b'\n');
            }
        }
        let frameworks = dir.path().join("Frameworks");
        std::fs::create_dir(&frameworks).unwrap();
        let file = dir.path().join("gnu.deb");
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(extract_deb_dylibs(&file, &frameworks).unwrap(), ["T.dylib"]);
    }

    fn extract(member: &str, data: &[u8], destination: &Path) -> Result<Vec<String>, QlError> {
        let mut deb = ar::Builder::new(Vec::new());
        deb.append(
            &ar::Header::new(member.as_bytes().to_vec(), data.len() as u64),
            data,
        )
        .unwrap();
        let file = destination.join("sample.deb");
        std::fs::write(&file, deb.into_inner().unwrap()).unwrap();
        extract_deb_dylibs(&file, destination)
    }

    #[test]
    fn extracts_xz_and_zstd_libraries_in_process() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        let payload = b"dylib fixture";
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, "usr/lib/Sample.dylib", payload.as_slice())
            .unwrap();
        let data = tar.into_inner().unwrap();
        let mut xz = xz2::write::XzEncoder::new(Vec::new(), 3);
        xz.write_all(&data).unwrap();
        let xz = xz.finish().unwrap();
        let zst = zstd::stream::encode_all(data.as_slice(), 1).unwrap();

        for (member, data) in [("data.tar.xz", xz), ("data.tar.zst", zst)] {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(
                extract(member, &data, dir.path()).unwrap(),
                ["Sample.dylib"]
            );
            assert_eq!(
                std::fs::read(dir.path().join("Sample.dylib")).unwrap(),
                payload
            );
        }
    }

    #[test]
    fn keeps_resources_and_rejects_replacement() {
        let mut tar = tar::Builder::new(Vec::new());
        for path in [
            "usr/lib/Test.dylib",
            "var/jb/Library/Example.bundle/en.lproj/Test.strings",
            "Library/Frameworks/Test.framework/Test",
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_mode(0o644);
            tar.append_data(&mut header, path, &b"abc"[..]).unwrap();
        }
        let data = tar.into_inner().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            extract("data.tar", &data, dir.path()).unwrap(),
            ["Test.dylib"]
        );
        for path in [
            "Example.bundle/en.lproj/Test.strings",
            "Test.framework/Test",
        ] {
            assert_eq!(std::fs::read(dir.path().join(path)).unwrap(), b"abc");
        }
        // The same package applied again keeps the identical copies.
        assert_eq!(
            extract("data.tar", &data, dir.path()).unwrap(),
            ["Test.dylib"]
        );
        std::fs::write(dir.path().join("Test.framework/Test"), b"xyz").unwrap();
        let err = extract("data.tar", &data, dir.path()).unwrap_err();
        assert!(err.message.contains("Test.framework"), "{}", err.message);
        assert_eq!(
            std::fs::read(dir.path().join("Test.framework/Test")).unwrap(),
            b"xyz"
        );
    }

    fn tar_with(files: &[&str], links: &[(&str, &str)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for path in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_mode(0o755);
            tar.append_data(&mut header, path, &b"abc"[..]).unwrap();
        }
        for (path, target) in links {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o777);
            header.set_size(0);
            header.set_entry_type(tar::EntryType::Symlink);
            tar.append_link(&mut header, path, target).unwrap();
        }
        tar.into_inner().unwrap()
    }

    #[test]
    fn keeps_relative_links_inside_a_framework() {
        let data = tar_with(
            &[
                "Library/Frameworks/Kit.framework/Versions/A/Kit",
                "Library/Frameworks/Kit.framework/Versions/A/Resources/Info.plist",
            ],
            &[
                ("Library/Frameworks/Kit.framework/Versions/Current", "A"),
                (
                    "Library/Frameworks/Kit.framework/Kit",
                    "Versions/Current/Kit",
                ),
                (
                    "Library/Frameworks/Kit.framework/Resources",
                    "./Versions/Current/Resources",
                ),
            ],
        );
        let dir = tempfile::tempdir().unwrap();
        assert!(extract("data.tar", &data, dir.path()).unwrap().is_empty());
        let framework = dir.path().join("Kit.framework");
        assert_eq!(
            std::fs::read_link(framework.join("Kit")).unwrap(),
            Path::new("Versions/Current/Kit")
        );
        assert_eq!(std::fs::read(framework.join("Kit")).unwrap(), b"abc");
        assert_eq!(
            std::fs::read(framework.join("Resources/Info.plist")).unwrap(),
            b"abc"
        );
    }

    #[test]
    fn rejects_framework_links_that_leave_the_bundle_dangle_or_loop() {
        let root = "Library/Frameworks/Kit.framework";
        let file = format!("{root}/Kit");
        let cases: Vec<(Vec<(String, &str)>, &str)> = vec![
            // Lexically outside the bundle.
            (vec![(format!("{root}/Escape"), "../../etc")], "outside"),
            (vec![(format!("{root}/Absolute"), "/etc/passwd")], "outside"),
            // Lexically inside, physically outside through another link.
            (
                vec![
                    (format!("{root}/Dir/Up"), ".."),
                    (format!("{root}/Escape"), "Dir/Up/.."),
                ],
                "outside",
            ),
            (vec![(format!("{root}/Missing"), "Nothing")], "dangling"),
            (
                vec![
                    (format!("{root}/Loop1"), "Loop2"),
                    (format!("{root}/Loop2"), "Loop1"),
                ],
                "loop",
            ),
        ];
        for (links, expected) in cases {
            let links: Vec<(&str, &str)> = links
                .iter()
                .map(|(path, target)| (path.as_str(), *target))
                .collect();
            let data = tar_with(&[file.as_str()], &links);
            let dir = tempfile::tempdir().unwrap();
            let err = extract("data.tar", &data, dir.path()).unwrap_err();
            assert_eq!(err.code, ErrorCode::IpaCorruptArchive);
            assert!(
                err.message.contains(expected),
                "{expected}: {}",
                err.message
            );
            // Nothing from a rejected package reaches the destination.
            let left: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(left, [std::ffi::OsString::from("sample.deb")]);
        }
    }

    #[test]
    fn rejects_hard_links_and_name_conflicts_inside_the_package() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        tar.append_data(&mut header, "Kit.bundle/a", &b"abc"[..])
            .unwrap();
        let mut link = tar::Header::new_gnu();
        link.set_size(0);
        link.set_entry_type(tar::EntryType::Link);
        tar.append_link(&mut link, "Kit.bundle/b", "Kit.bundle/a")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = extract("data.tar", &tar.into_inner().unwrap(), dir.path()).unwrap_err();
        assert!(err.message.contains("unsupported item"), "{}", err.message);

        for files in [
            ["usr/lib/Same.dylib", "var/jb/usr/lib/Same.dylib"],
            [
                "usr/lib/Kit.framework/Kit",
                "Library/Frameworks/Kit.framework/Info.plist",
            ],
        ] {
            let dir = tempfile::tempdir().unwrap();
            let err = extract("data.tar", &tar_with(&files, &[]), dir.path()).unwrap_err();
            assert!(
                err.message.contains("two different items"),
                "{}",
                err.message
            );
        }
    }

    #[test]
    fn extracts_only_regular_libraries() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Symlink);
        tar.append_link(&mut header, "Alias.dylib", "Sample.dylib")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = extract("data.tar", &tar.into_inner().unwrap(), dir.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaCorruptArchive);
        assert!(!dir.path().join("Alias.dylib").exists());
    }

    #[test]
    fn preserves_executable_mode_strips_setuid_and_handles_confined_symlinks() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut reg = tar::Header::new_gnu();
        let payload = b"dylib core";
        reg.set_size(payload.len() as u64);
        reg.set_mode(0o4644);
        tar.append_data(&mut reg, "usr/lib/Core.dylib", payload.as_slice())
            .unwrap();

        let mut link = tar::Header::new_gnu();
        link.set_mode(0o777);
        link.set_size(0);
        link.set_entry_type(tar::EntryType::Symlink);
        tar.append_link(&mut link, "usr/lib/CoreAlias.dylib", "Core.dylib")
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let libs = extract("data.tar", &tar.into_inner().unwrap(), dir.path()).unwrap();
        assert_eq!(libs, ["Core.dylib"]);
        let mode = std::fs::metadata(dir.path().join("Core.dylib"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o755);
        assert_eq!(
            std::fs::read_link(dir.path().join("CoreAlias.dylib")).unwrap(),
            Path::new("Core.dylib")
        );

        let mut bad_tar = tar::Builder::new(Vec::new());
        let mut bad = tar::Header::new_gnu();
        bad.set_mode(0o777);
        bad.set_size(0);
        bad.set_entry_type(tar::EntryType::Symlink);
        bad_tar
            .append_link(&mut bad, "usr/lib/Escape.dylib", "../../../etc/passwd")
            .unwrap();
        let dir2 = tempfile::tempdir().unwrap();
        let err = extract("data.tar", &bad_tar.into_inner().unwrap(), dir2.path()).unwrap_err();
        assert_eq!(err.code, ErrorCode::IpaCorruptArchive);
    }
}
