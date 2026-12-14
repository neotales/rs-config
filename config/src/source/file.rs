//! Shared path and text handling for the file-format sources.

use std::{fs::File, io, io::Read as _, path::Path};

#[cfg(any(
    feature = "dotenv",
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml",
    feature = "yaml",
    feature = "ini",
    feature = "reload"
))]
/// The default size cap for file provider reads, in bytes (`16` MiB).
///
/// A regular file larger than this is rejected instead of being read unbounded. Every file
/// provider accepts a `max_bytes` override to change it.
pub const DEFAULT_MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

#[cfg(any(
    feature = "dotenv",
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml",
    feature = "yaml",
    feature = "ini",
    feature = "reload"
))]
use crate::SourceError;

pub(crate) fn is_true_not_found(path: &Path, error: &io::Error) -> bool {
    if error.kind() != io::ErrorKind::NotFound {
        return false;
    }
    #[cfg(windows)]
    {
        for ancestor in path.ancestors().skip(1) {
            if let Ok(meta) = std::fs::symlink_metadata(ancestor)
                && !meta.is_dir()
            {
                return false;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    true
}

/// Reads one file as bytes.
///
/// `optional` controls exactly one case: an actual [`io::ErrorKind::NotFound`] from opening the
/// path becomes `Ok(None)`. Every other failure is [`SourceError::unavailable`].
///
/// Only regular files are read: a FIFO, device, socket, or directory is rejected without
/// opening it, so a hostile path cannot block the load. The opened descriptor is re-checked
/// after opening, defeating a swap between the pre-open check and the open. The read is capped
/// at `max_bytes`: a file larger than the cap is [`SourceError::invalid`], never truncated.
#[cfg(any(
    feature = "dotenv",
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml",
    feature = "yaml",
    feature = "ini"
))]
pub(crate) fn read_bytes(
    path: &Path,
    optional: bool,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, SourceError> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {}
        Err(error) if optional && is_true_not_found(path, &error) => return Ok(None),
        _ => return Err(SourceError::unavailable()),
    }
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if optional && is_true_not_found(path, &error) => return Ok(None),
        Err(_) => return Err(SourceError::unavailable()),
    };
    match file.metadata() {
        Ok(meta) if meta.file_type().is_file() => {}
        _ => return Err(SourceError::unavailable()),
    }
    let mut bytes = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    if file
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| SourceError::unavailable())?
        > max_bytes
    {
        return Err(SourceError::invalid());
    }
    Ok(Some(bytes))
}

/// Reads one file as UTF-8 text.
///
/// A file that is not UTF-8 is [`SourceError::invalid`]. A single leading UTF-8 byte-order mark
/// (`\u{FEFF}`) is stripped uniformly across all text formats. An absent optional file is
/// `Ok(None)`; see [`read_bytes`].
#[cfg(any(
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml",
    feature = "yaml",
    feature = "ini"
))]
pub(crate) fn read_text(
    path: &Path,
    optional: bool,
    max_bytes: usize,
) -> Result<Option<String>, SourceError> {
    match read_bytes(path, optional, max_bytes)? {
        Some(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| SourceError::invalid())?;
            Ok(Some(
                text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned(),
            ))
        }
        None => Ok(None),
    }
}
