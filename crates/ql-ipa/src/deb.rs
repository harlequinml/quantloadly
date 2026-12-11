//! Extract tweak libraries without executing an archive utility.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use bzip2::read::BzDecoder;
use flate2::read::MultiGzDecoder;
use ql_types::{ErrorCode, QlError};
use xz2::{read::XzDecoder, stream::Stream};

use crate::archive::sanitize_relative_path;

const MAX_DEB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TAR_BYTES: u64 = 256 * 1024 * 1024;
const MAX_DECODER_MEMORY: u64 = 64 * 1024 * 1024;
const MAX_TAR_ENTRIES: usize = 20_000;

pub(super) fn extract_deb_dylibs(
    deb_path: &Path,
    frameworks_dir: &Path,
) -> Result<Vec<String>, QlError> {
    let file = File::open(deb_path).map_err(corrupt_deb)?;
    if file.metadata().map_err(corrupt_deb)?.len() > MAX_DEB_BYTES {
        return Err(corrupt_deb("package exceeds 64 MiB"));
    }

    let mut archive = ar::Archive::new(file.take(MAX_DEB_BYTES + 1));
    while let Some(entry) = archive.next_entry() {
        let entry = entry.map_err(corrupt_deb)?;
        let reader: Box<dyn Read> = match entry.header().identifier() {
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
            _ => continue,
        };
        return extract_tar_dylibs(reader, frameworks_dir);
    }
    Err(corrupt_deb("missing data archive"))
}

fn extract_tar_dylibs(reader: impl Read, destination: &Path) -> Result<Vec<String>, QlError> {
    let mut tar = tar::Archive::new(reader.take(MAX_TAR_BYTES + 1));
    let mut libraries = Vec::new();
    let stage = tempfile::tempdir_in(destination).map_err(corrupt_deb)?;
    for (index, entry) in tar.entries().map_err(corrupt_deb)?.enumerate() {
        if index >= MAX_TAR_ENTRIES {
            return Err(corrupt_deb("too many tar entries"));
        }
        let mut entry = entry.map_err(corrupt_deb)?;
        let path = sanitize_relative_path(&entry.path().map_err(corrupt_deb)?.to_string_lossy())?;
        if path.extension().is_none_or(|ext| ext != "dylib") {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            return Err(corrupt_deb("a dylib entry must be a regular file"));
        }
        if entry.size() > MAX_DEB_BYTES {
            return Err(corrupt_deb("dylib exceeds 64 MiB"));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| corrupt_deb("invalid dylib filename"))?
            .to_owned();
        let mut output = File::create(stage.path().join(&name)).map_err(corrupt_deb)?;
        let written = io::copy(&mut entry, &mut output).map_err(corrupt_deb)?;
        if written != entry.size() {
            return Err(corrupt_deb("truncated dylib"));
        }
        libraries.push(name);
    }
    // Read through archive padding and the compression trailer under the same budget.
    let mut remaining = tar.into_inner();
    io::copy(&mut remaining, &mut io::sink()).map_err(corrupt_deb)?;
    if remaining.limit() == 0 {
        return Err(corrupt_deb("decompressed tar exceeds 256 MiB"));
    }
    for item in std::fs::read_dir(stage.path()).map_err(corrupt_deb)? {
        let item = item.map_err(corrupt_deb)?;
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
}
