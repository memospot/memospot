//! Staged archive extraction for downloaded server assets.
//!
//! Format is sniffed from content (zip magic, gzip magic, else
//! raw binary). Unsafe entries — absolute paths, traversal,
//! links — reject the whole archive before anything else is
//! trusted; total extracted size is capped relative to the
//! compressed asset. Exactly one `memos`/`memos.exe` candidate at
//! any depth is required; a sibling `dist` tree stages with it
//! and every other file is ignored by the caller.

#[cfg(test)]
mod tests;

use super::journal::is_binary_candidate_name;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Extracted install staged under one staging directory.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ExtractedInstall {
    /// The single binary candidate inside the extraction root.
    pub binary_path: PathBuf,
    /// The candidate's sibling `dist` tree, when the archive
    /// carried one.
    pub dist_dir: Option<PathBuf>,
}

/// Extraction failures. Every variant aborts before the running
/// server is touched.
#[derive(Debug)]
pub(crate) enum ArchiveError {
    Io { path: PathBuf, error: String },
    UnsafeEntry(String),
    TooLarge { cap: u64 },
    NoBinaryCandidate,
    MultipleBinaryCandidates(Vec<String>),
    Malformed(String),
    Cancelled,
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, error } => {
                write!(f, "extraction failed at {}: {error}", path.display())
            }
            Self::UnsafeEntry(entry) => write!(f, "archive entry is unsafe: {entry}"),
            Self::TooLarge { cap } => {
                write!(f, "extracted size exceeds the limit of {cap} bytes")
            }
            Self::NoBinaryCandidate => write!(f, "archive contains no memos binary"),
            Self::MultipleBinaryCandidates(names) => {
                write!(
                    f,
                    "archive contains multiple memos binaries: {}",
                    names.join(", ")
                )
            }
            Self::Malformed(error) => write!(f, "archive is malformed: {error}"),
            Self::Cancelled => write!(f, "extraction cancelled"),
        }
    }
}

impl std::error::Error for ArchiveError {}

fn io_error(path: &Path, error: &std::io::Error) -> ArchiveError {
    ArchiveError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

/// Extracted-size cap relative to the compressed asset: generous
/// for binary+dist archives (~4x observed), hard-bounded.
pub(crate) fn extraction_cap(asset_size: u64) -> u64 {
    asset_size
        .saturating_mul(4)
        .saturating_add(64 * 1024 * 1024)
}

/// Whether an archive entry path is safe to write under a root:
/// relative, no traversal, no drive or root prefix.
fn is_safe_entry_path(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    let text = path.as_os_str().to_string_lossy();
    let drive_relative = text.len() >= 2 && text.as_bytes()[1] == b':';
    !drive_relative
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

/// Extract `archive_path` (zip, tar.gz, or raw binary) into
/// `extracted_dir`, which the caller owns and cleans up.
pub(crate) async fn extract(
    archive_path: &Path,
    extracted_dir: &Path,
    asset_size: u64,
    is_cancelled: &std::sync::Arc<AtomicBool>,
) -> Result<ExtractedInstall, ArchiveError> {
    if is_cancelled.load(Ordering::SeqCst) {
        return Err(ArchiveError::Cancelled);
    }
    let sniff = sniff_format(archive_path).await?;
    match sniff {
        ArchiveFormat::Zip => {
            extract_zip(archive_path, extracted_dir, asset_size, is_cancelled).await
        }
        ArchiveFormat::TarGz => {
            let archive_path = archive_path.to_path_buf();
            let extracted_dir = extracted_dir.to_path_buf();
            let is_cancelled_ = is_cancelled.clone();
            let cap = extraction_cap(asset_size);
            tokio::task::spawn_blocking(move || {
                extract_tar_gz(&archive_path, &extracted_dir, cap, &is_cancelled_)
            })
            .await
            .unwrap_or_else(|error| Err(ArchiveError::Malformed(error.to_string())))
        }
        ArchiveFormat::Raw => {
            // Stage under `extracted/` like the archive formats:
            // the caller downloads into the same staging dir, so
            // copying onto the same path would truncate the asset.
            let dest_dir = extracted_dir.join("extracted");
            tokio::fs::create_dir_all(&dest_dir)
                .await
                .map_err(|error| io_error(&dest_dir, &error))?;
            let binary_path = dest_dir.join(archive_path.file_name().unwrap_or_default());
            if binary_path != archive_path {
                tokio::fs::copy(archive_path, &binary_path)
                    .await
                    .map_err(|error| io_error(archive_path, &error))?;
            }
            if !is_binary_candidate_name(
                binary_path
                    .file_name()
                    .map(|name| name.to_string_lossy())
                    .as_deref()
                    .unwrap_or_default(),
            ) {
                // A raw asset keeps its release name; normalize
                // to the platform binary name so the candidate
                // rule (exactly one memos/memos.exe) is uniform.
                let renamed = dest_dir.join(super::journal::binary_file_name());
                tokio::fs::rename(&binary_path, &renamed)
                    .await
                    .map_err(|error| io_error(&binary_path, &error))?;
                make_executable(&renamed)?;
                return Ok(ExtractedInstall {
                    binary_path: renamed,
                    dist_dir: None,
                });
            }
            make_executable(&binary_path)?;
            Ok(ExtractedInstall {
                binary_path,
                dist_dir: None,
            })
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ArchiveFormat {
    Zip,
    TarGz,
    Raw,
}

async fn sniff_format(path: &Path) -> Result<ArchiveFormat, ArchiveError> {
    use tokio::io::AsyncReadExt;
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|error| io_error(path, &error))?;
    let mut magic = [0u8; 4];
    let read = file
        .read(&mut magic)
        .await
        .map_err(|error| io_error(path, &error))?;
    if read >= 2 && &magic[..2] == b"PK" {
        Ok(ArchiveFormat::Zip)
    } else if read >= 2 && magic[..2] == [0x1f, 0x8b] {
        Ok(ArchiveFormat::TarGz)
    } else {
        Ok(ArchiveFormat::Raw)
    }
}

async fn extract_zip(
    archive_path: &Path,
    extracted_dir: &Path,
    asset_size: u64,
    is_cancelled: &std::sync::Arc<AtomicBool>,
) -> Result<ExtractedInstall, ArchiveError> {
    use async_zip::tokio::read::seek::ZipFileReader;

    let file = tokio::fs::File::open(archive_path)
        .await
        .map_err(|error| io_error(archive_path, &error))?;
    let mut reader = ZipFileReader::with_tokio(tokio::io::BufReader::new(file))
        .await
        .map_err(|error| ArchiveError::Malformed(error.to_string()))?;
    let cap = extraction_cap(asset_size);

    // Metadata pass: safety and size before any byte is written.
    let mut entries: Vec<(String, u64, bool, bool)> = Vec::new();
    for stored in reader.file().entries() {
        // StoredZipEntry dereferences to its ZipEntry.
        let entry = stored;
        let name = entry
            .filename()
            .as_str()
            .map_err(|error| ArchiveError::Malformed(error.to_string()))?
            .to_string();
        let is_link = entry
            .unix_permissions()
            .map(|mode| mode & 0o170000 == 0o120000)
            .unwrap_or(false);
        entries.push((
            name,
            entry.uncompressed_size(),
            entry.dir().unwrap_or(false),
            is_link,
        ));
    }
    let mut total: u64 = 0;
    for (name, size, _, is_link) in &entries {
        if *is_link || !is_safe_entry_path(Path::new(name)) {
            return Err(ArchiveError::UnsafeEntry(name.clone()));
        }
        total = total.saturating_add(*size);
        if total > cap {
            return Err(ArchiveError::TooLarge { cap });
        }
    }

    tokio::fs::create_dir_all(extracted_dir)
        .await
        .map_err(|error| io_error(extracted_dir, &error))?;
    // The cap binds ACTUAL streamed bytes, not header claims: a
    // crafted archive can declare small sizes and expand far
    // beyond them, so each entry copy is limited to the
    // remaining budget and the running total is enforced.
    let mut written_total: u64 = 0;
    for (index, (name, _, is_dir, _)) in entries.iter().enumerate() {
        if is_cancelled.load(Ordering::SeqCst) {
            return Err(ArchiveError::Cancelled);
        }
        let dest = extracted_dir.join("extracted").join(name);
        if *is_dir {
            tokio::fs::create_dir_all(&dest)
                .await
                .map_err(|error| io_error(&dest, &error))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| io_error(parent, &error))?;
        }
        let entry_reader = reader
            .reader_without_entry(index)
            .await
            .map_err(|error| ArchiveError::Malformed(error.to_string()))?;
        let entry_reader = tokio_util::compat::FuturesAsyncReadCompatExt::compat(entry_reader);
        let mut out = tokio::fs::File::create(&dest)
            .await
            .map_err(|error| io_error(&dest, &error))?;
        let remaining = (cap + 1).saturating_sub(written_total);
        let copied = {
            use tokio::io::AsyncReadExt;
            let mut limited = entry_reader.take(remaining);
            tokio::io::copy(&mut limited, &mut out)
                .await
                .map_err(|error| io_error(archive_path, &error))?
        };
        written_total += copied;
        if written_total > cap {
            return Err(ArchiveError::TooLarge { cap });
        }
    }

    let root = extracted_dir.join("extracted");
    finish_extraction(root)
}

fn extract_tar_gz(
    archive_path: &Path,
    extracted_dir: &Path,
    cap: u64,
    is_cancelled: &AtomicBool,
) -> Result<ExtractedInstall, ArchiveError> {
    let file =
        std::fs::File::open(archive_path).map_err(|error| io_error(archive_path, &error))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    let root = extracted_dir.join("extracted");
    std::fs::create_dir_all(&root).map_err(|error| io_error(&root, &error))?;
    let mut total: u64 = 0;
    let mut written_total: u64 = 0;
    let entries = archive
        .entries()
        .map_err(|error| ArchiveError::Malformed(error.to_string()))?;
    for entry in entries {
        if is_cancelled.load(Ordering::SeqCst) {
            return Err(ArchiveError::Cancelled);
        }
        let entry = entry.map_err(|error| ArchiveError::Malformed(error.to_string()))?;
        let path = entry
            .path()
            .map_err(|error| ArchiveError::Malformed(error.to_string()))?
            .into_owned();
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink()
            || entry_type == tar::EntryType::Link
            || !is_safe_entry_path(&path)
        {
            return Err(ArchiveError::UnsafeEntry(
                path.to_string_lossy().into_owned(),
            ));
        }
        total = total.saturating_add(entry.header().size().unwrap_or(0));
        if total > cap {
            return Err(ArchiveError::TooLarge { cap });
        }
        if entry_type.is_dir() {
            let dest = root.join(&path);
            std::fs::create_dir_all(&dest).map_err(|error| io_error(&dest, &error))?;
            continue;
        }
        if !entry_type.is_file() {
            return Err(ArchiveError::UnsafeEntry(
                path.to_string_lossy().into_owned(),
            ));
        }
        let dest = root.join(&path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|error| io_error(parent, &error))?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|error| io_error(&dest, &error))?;
        let remaining = (cap + 1).saturating_sub(written_total);
        let mut limited = entry.take(remaining);
        let copied = std::io::copy(&mut limited, &mut out)
            .map_err(|error| io_error(archive_path, &error))?;
        written_total += copied;
        if written_total > cap {
            return Err(ArchiveError::TooLarge { cap });
        }
    }
    finish_extraction(root)
}

/// Locate the single binary candidate in a fully extracted tree
/// and pair it with a sibling `dist`.
fn finish_extraction(root: PathBuf) -> Result<ExtractedInstall, ArchiveError> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    collect_candidates(&root, &mut candidates);
    match candidates.len() {
        0 => Err(ArchiveError::NoBinaryCandidate),
        1 => {
            let binary_path = candidates.remove(0);
            make_executable(&binary_path)?;
            let dist_dir = binary_path
                .parent()
                .map(|parent| parent.join("dist"))
                .filter(|dist| dist.is_dir());
            Ok(ExtractedInstall {
                binary_path,
                dist_dir,
            })
        }
        _ => Err(ArchiveError::MultipleBinaryCandidates(
            candidates
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        )),
    }
}

fn collect_candidates(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_candidates(&path, found);
        } else if path
            .file_name()
            .map(|name| is_binary_candidate_name(&name.to_string_lossy()))
            .unwrap_or(false)
        {
            found.push(path);
        }
    }
}

/// Make the staged binary executable on Unix; no-op elsewhere.
fn make_executable(path: &Path) -> Result<(), ArchiveError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)
            .map_err(|error| io_error(path, &error))?
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).map_err(|error| io_error(path, &error))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
