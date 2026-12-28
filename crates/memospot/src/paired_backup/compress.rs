//! Compressed artifact storage for paired backups (schema 2).
//!
//! Every artifact is stored as its own zstd-compressed zip
//! archive inside the backup directory: the binary and the
//! database as `<file_name>.zst.zip` holding one entry named
//! after the artifact, the `dist` tree as `dist.zst.zip` holding
//! one entry per file (plus directory entries so empty
//! directories survive). This mirrors the pre-migration database
//! backups, which have always been zstd zips. The manifest stays
//! plain JSON beside the archives so listing never decompresses.
//!
//! The manifest's `sha256`/`size` (and the dist `tree_hash`,
//! `file_count`, `total_size`) always describe the decompressed
//! bytes; the journal and active install record consume the
//! binary hash as the installed binary's hash. Each record's
//! `stored_size` is the archive's size on disk and is what
//! listing reports. Verification checks the stored size, then
//! the entry set (names, no links or duplicates, zstd entries,
//! claimed sizes), then streams the decompressed bytes through
//! the recorded hashes under exact-size caps taken from the
//! manifest, so a crafted archive cannot expand past the pair
//! its manifest describes. Extraction applies the same caps
//! while streaming into the caller's staging path.
//!
//! Callers box these futures at the seam: the updater's deeply
//! nested restore chains run within a test thread's stack in
//! debug builds, and unboxed futures keep their (buffered)
//! state on that stack.

use super::restore::artifact_path;
use super::tree::{hex_lower, tree_entries};
use super::{BackupError, DIST_ARCHIVE_NAME, DistRecord, io_error};
use async_zip::tokio::write::ZipFileWriter as TokioZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::compat::FuturesAsyncWriteCompatExt;

/// The stored archive name for one artifact file name.
pub(super) fn stored_file_name(file_name: &str) -> String {
    format!("{file_name}.zst.zip")
}

/// Join a manifest-recorded artifact name to its stored archive
/// inside the backup directory. The recorded name is validated
/// exactly as before (one plain component), so a crafted name
/// is refused with its original spelling.
pub(super) fn stored_artifact_path(
    backup_dir: &Path,
    file_name: &str,
) -> Result<PathBuf, BackupError> {
    let plain = artifact_path(backup_dir, file_name)?;
    Ok(plain.with_file_name(stored_file_name(file_name)))
}

/// The decompressed identity and stored size of one archive
/// written by this module.
pub(super) struct CompressedArtifact {
    pub(super) sha256: String,
    pub(super) size: u64,
    pub(super) stored_size: u64,
}

fn archive_error(zip_path: &Path, error: impl std::fmt::Display) -> BackupError {
    BackupError::Io {
        path: zip_path.to_path_buf(),
        error: format!("malformed backup archive: {error}"),
    }
}

async fn new_zip_writer(zip_path: &Path) -> Result<TokioZipFileWriter<File>, BackupError> {
    let file = File::create(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    Ok(async_zip::base::write::ZipFileWriter::with_tokio(file))
}

/// Close the zip writer and flush the underlying file: tokio's
/// file writes complete asynchronously on a blocking task, so a
/// size measured before the flush could miss the final queued
/// central-directory bytes.
async fn finish_writer(
    writer: TokioZipFileWriter<File>,
    zip_path: &Path,
) -> Result<(), BackupError> {
    let compat = writer
        .close()
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut file = compat.into_inner();
    file.flush()
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    Ok(())
}

async fn stored_size_of(zip_path: &Path) -> Result<u64, BackupError> {
    Ok(tokio::fs::metadata(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?
        .len())
}

/// Stream one source file into a zstd zip entry, hashing the
/// bytes actually fed to the compressor so the returned digest
/// describes the archived bytes even if the source changes
/// during capture.
async fn write_entry_from_file(
    source: &Path,
    entry_name: &str,
    writer: &mut TokioZipFileWriter<File>,
    zip_path: &Path,
) -> Result<(String, u64), BackupError> {
    let mut input = File::open(source)
        .await
        .map_err(|error| io_error(source, &error))?;
    let builder = ZipEntryBuilder::new(entry_name.to_string().into(), Compression::Zstd);
    let entry_writer = writer
        .write_entry_stream(builder)
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut entry_compat = entry_writer.compat_write();
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = input
            .read(&mut buffer)
            .await
            .map_err(|error| io_error(source, &error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
        entry_compat
            .write_all(&buffer[..read])
            .await
            .map_err(|error| io_error(zip_path, &error))?;
    }
    entry_compat
        .into_inner()
        .close()
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    Ok((hex_lower(&hasher.finalize()), size))
}

/// Write `source` as a one-entry zstd zip at `zip_path`, the
/// entry carrying `entry_name`.
pub(super) async fn write_compressed_file(
    source: &Path,
    zip_path: &Path,
    entry_name: &str,
) -> Result<CompressedArtifact, BackupError> {
    let mut writer = new_zip_writer(zip_path).await?;
    let (sha256, size) = Box::pin(write_entry_from_file(
        source,
        entry_name,
        &mut writer,
        zip_path,
    ))
    .await?;
    finish_writer(writer, zip_path).await?;
    Ok(CompressedArtifact {
        sha256,
        size,
        stored_size: stored_size_of(zip_path).await?,
    })
}

/// Write a dist tree as one zstd zip at `zip_path`: a directory
/// entry per directory (so empty trees survive) and one zstd
/// entry per file, names relative to the tree root with `/`
/// separators. The returned record's hashes cover the bytes fed
/// to the compressor, combined over the sorted
/// `relative-path\0file-sha256\n` lines verification recomputes,
/// so a manifest written from them verifies against the
/// extracted tree.
pub(super) async fn write_dist_archive(
    source_dist: &Path,
    zip_path: &Path,
) -> Result<DistRecord, BackupError> {
    let (dirs, files) = tree_entries(source_dist).await?;
    let mut writer = new_zip_writer(zip_path).await?;
    for dir in &dirs {
        let builder = ZipEntryBuilder::new(format!("{dir}/").into(), Compression::Stored);
        let entry_writer = writer
            .write_entry_stream(builder)
            .await
            .map_err(|error| archive_error(zip_path, error))?;
        entry_writer
            .compat_write()
            .into_inner()
            .close()
            .await
            .map_err(|error| archive_error(zip_path, error))?;
    }
    let mut hasher = Sha256::new();
    let mut total_size = 0u64;
    for (relative, path) in &files {
        let (file_hash, size) =
            Box::pin(write_entry_from_file(path, relative, &mut writer, zip_path)).await?;
        total_size += size;
        hasher.update(format!("{relative}\0{file_hash}\n").as_bytes());
    }
    let file_count = files.len() as u64;
    finish_writer(writer, zip_path).await?;
    Ok(DistRecord {
        file_count,
        total_size,
        tree_hash: hex_lower(&hasher.finalize()),
        stored_size: stored_size_of(zip_path).await?,
    })
}

type ZipReader = async_zip::tokio::read::seek::ZipFileReader<tokio::io::BufReader<File>>;

async fn open_reader(zip_path: &Path) -> Result<ZipReader, BackupError> {
    let file = File::open(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    ZipReader::with_tokio(tokio::io::BufReader::new(file))
        .await
        .map_err(|error| archive_error(zip_path, error))
}

fn is_link_permissions(unix_permissions: Option<u16>) -> bool {
    unix_permissions
        .map(|mode| mode & 0o170000 == 0o120000)
        .unwrap_or(false)
}

async fn check_stored_size(zip_path: &Path, stored_size: u64) -> Result<(), BackupError> {
    let actual = stored_size_of(zip_path).await?;
    if actual != stored_size {
        return Err(BackupError::Io {
            path: zip_path.to_path_buf(),
            error: format!(
                "stored backup archive size mismatch: expected {stored_size} bytes, found {actual}"
            ),
        });
    }
    Ok(())
}

/// Stream one entry through SHA-256 under an exact streamed cap:
/// producing more than `limit` bytes is a malformed archive, not
/// a hash the caller compares.
async fn hash_entry(
    reader: &mut ZipReader,
    index: usize,
    limit: u64,
    zip_path: &Path,
) -> Result<(String, u64), BackupError> {
    use tokio_util::compat::FuturesAsyncReadCompatExt;

    let entry_reader = reader
        .reader_without_entry(index)
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut entry_reader = entry_reader.compat();
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = entry_reader
            .read(&mut buffer)
            .await
            .map_err(|error| io_error(zip_path, &error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > limit {
            return Err(archive_error(
                zip_path,
                format!("extracted size exceeds the limit of {limit} bytes"),
            ));
        }
        hasher.update(&buffer[..read]);
    }
    Ok((hex_lower(&hasher.finalize()), size))
}

/// Verify one stored single-file archive against its record:
/// stored size, exactly one zstd entry named after the artifact
/// claiming the recorded decompressed size, and the streamed
/// decompressed hash and size.
pub(super) async fn verify_compressed_file(
    backup_dir: &Path,
    file_name: &str,
    expected_sha256: &str,
    expected_size: u64,
    stored_size: u64,
    artifact: &'static str,
) -> Result<(), BackupError> {
    let zip_path = stored_artifact_path(backup_dir, file_name)?;
    if !zip_path.is_file() {
        return Err(BackupError::ArtifactMissing(zip_path));
    }
    check_stored_size(&zip_path, stored_size).await?;
    let mut reader = open_reader(&zip_path).await?;
    let reject = |detail: String| archive_error(&zip_path, detail);
    let entry_count = reader.file().entries().len();
    if entry_count != 1 {
        return Err(reject(format!(
            "backup archive must hold exactly one entry, found {entry_count}"
        )));
    }
    let (name, matches_record) = {
        let entry = &reader.file().entries()[0];
        let name = entry
            .filename()
            .as_str()
            .map_err(|error| reject(error.to_string()))?
            .to_string();
        let matches_record = !entry.dir().unwrap_or(false)
            && !is_link_permissions(entry.unix_permissions())
            && entry.compression() == Compression::Zstd
            && entry.uncompressed_size() == expected_size;
        (name, matches_record)
    };
    if name != file_name || !matches_record {
        return Err(reject(format!(
            "backup archive entry does not match the recorded artifact {file_name}"
        )));
    }
    let (sha256, size) = Box::pin(hash_entry(&mut reader, 0, expected_size, &zip_path)).await?;
    if size != expected_size {
        return Err(BackupError::HashMismatch {
            artifact,
            expected: format!("{expected_size} bytes"),
            actual: format!("{size} bytes"),
        });
    }
    if sha256 != expected_sha256 {
        return Err(BackupError::HashMismatch {
            artifact,
            expected: expected_sha256.to_string(),
            actual: sha256,
        });
    }
    Ok(())
}

struct DistEntryMeta {
    name: String,
    uncompressed_size: u64,
    is_dir: bool,
    is_link: bool,
    is_zstd: bool,
}

/// Normalize one dist entry name to its single-slash relative
/// form, or `None` when it is not a safe relative path (empty,
/// absolute, or any non-normal component). Normalizing before
/// the duplicate check, hashing, and extraction matters because
/// `Path::components()` collapses repeated separators: without
/// it, `a/b` and `a//b` would pass as distinct entries yet
/// extract onto the same destination file.
fn normalized_dist_name(name: &str, is_dir: bool) -> Option<String> {
    let stripped = name.strip_suffix('/').filter(|_| is_dir);
    let candidate = Path::new(stripped.unwrap_or(name));
    let mut parts: Vec<String> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

async fn read_dist_entries(zip_path: &Path) -> Result<Vec<DistEntryMeta>, BackupError> {
    let reader = open_reader(zip_path).await?;
    let mut entries = Vec::new();
    for stored in reader.file().entries() {
        let entry = stored;
        let name = entry
            .filename()
            .as_str()
            .map_err(|error| archive_error(zip_path, error))?
            .to_string();
        entries.push(DistEntryMeta {
            name,
            uncompressed_size: entry.uncompressed_size(),
            is_dir: entry.dir().unwrap_or(false),
            is_link: is_link_permissions(entry.unix_permissions()),
            is_zstd: entry.compression() == Compression::Zstd,
        });
    }
    Ok(entries)
}

/// Validate the dist entry set and return it with its reader:
/// safe relative names only, no duplicates (a directory entry
/// and a file of the same path collide), no links, file entries
/// zstd-compressed, and claimed sizes within the recorded
/// decompressed total.
async fn validated_dist_entries(
    zip_path: &Path,
    expected_total_size: u64,
) -> Result<(ZipReader, Vec<DistEntryMeta>), BackupError> {
    let mut entries = read_dist_entries(zip_path).await?;
    let reject = |detail: String| archive_error(zip_path, detail);
    let mut seen: HashSet<String> = HashSet::new();
    let mut claimed_total = 0u64;
    for entry in &mut entries {
        let Some(normalized) = normalized_dist_name(&entry.name, entry.is_dir) else {
            return Err(reject(format!(
                "backup archive entry is unsafe or duplicated: {}",
                entry.name
            )));
        };
        entry.name = normalized;
        // Default Windows/macOS volumes are case-insensitive, so
        // App.js and app.js would extract onto the same file
        // there even though they are distinct on Linux: fold the
        // duplicate key by case on those platforms.
        let duplicate_key = if cfg!(any(windows, target_os = "macos")) {
            entry.name.to_lowercase()
        } else {
            entry.name.clone()
        };
        if entry.is_link || (!entry.is_dir && !entry.is_zstd) || !seen.insert(duplicate_key) {
            return Err(reject(format!(
                "backup archive entry is unsafe or duplicated: {}",
                entry.name
            )));
        }
        if !entry.is_dir {
            claimed_total = claimed_total.saturating_add(entry.uncompressed_size);
        }
    }
    if claimed_total > expected_total_size {
        return Err(reject(format!(
            "extracted size exceeds the limit of {expected_total_size} bytes"
        )));
    }
    Ok((open_reader(zip_path).await?, entries))
}

/// Verify the stored dist archive against its record: stored
/// size, entry-set validation, then the streamed per-file
/// hashes recombined into the tree hash in sorted order.
pub(super) async fn verify_dist_archive(
    backup_dir: &Path,
    dist: &DistRecord,
) -> Result<(), BackupError> {
    let zip_path = backup_dir.join(DIST_ARCHIVE_NAME);
    if !zip_path.is_file() {
        return Err(BackupError::ArtifactMissing(zip_path));
    }
    check_stored_size(&zip_path, dist.stored_size).await?;
    let (mut reader, entries) = validated_dist_entries(&zip_path, dist.total_size).await?;
    let mut hashed: Vec<(String, String, u64)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.is_dir {
            continue;
        }
        let (file_hash, size) = Box::pin(hash_entry(
            &mut reader,
            index,
            entry.uncompressed_size,
            &zip_path,
        ))
        .await?;
        hashed.push((entry.name.clone(), file_hash, size));
    }
    let file_count = hashed.len() as u64;
    let total_size: u64 = hashed.iter().map(|(_, _, size)| *size).sum();
    if file_count != dist.file_count || total_size != dist.total_size {
        return Err(BackupError::HashMismatch {
            artifact: "dist",
            expected: format!("{} files, {} bytes", dist.file_count, dist.total_size),
            actual: format!("{file_count} files, {total_size} bytes"),
        });
    }
    hashed.sort_by(|left, right| left.0.cmp(&right.0));
    let mut hasher = Sha256::new();
    for (relative, file_hash, _) in &hashed {
        hasher.update(format!("{relative}\0{file_hash}\n").as_bytes());
    }
    let tree_hash = hex_lower(&hasher.finalize());
    if tree_hash != dist.tree_hash {
        return Err(BackupError::HashMismatch {
            artifact: "dist",
            expected: dist.tree_hash.clone(),
            actual: tree_hash,
        });
    }
    Ok(())
}

/// Stream one entry of a stored single-file archive to `out`
/// under the exact recorded decompressed size. The caller owns
/// `out` (a staging path) and removes it on error.
pub(super) async fn extract_compressed_file(
    zip_path: &Path,
    entry_name: &str,
    expected_size: u64,
    out: &Path,
) -> Result<(), BackupError> {
    use tokio_util::compat::FuturesAsyncReadCompatExt;

    let mut reader = open_reader(zip_path).await?;
    let reject = |detail: String| archive_error(zip_path, detail);
    let matching: Vec<usize> = reader
        .file()
        .entries()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            if entry.compression() == Compression::Zstd
                && !entry.dir().unwrap_or(false)
                && !is_link_permissions(entry.unix_permissions())
                && entry.uncompressed_size() == expected_size
                && entry.filename().as_str().ok() == Some(entry_name)
            {
                Some(index)
            } else {
                None
            }
        })
        .collect();
    if matching.len() != 1 {
        return Err(reject(format!(
            "backup archive entry does not match the recorded artifact {entry_name}"
        )));
    }
    let entry_reader = reader
        .reader_without_entry(matching[0])
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let entry_reader = entry_reader.compat();
    let mut out_file = File::create(out)
        .await
        .map_err(|error| io_error(out, &error))?;
    let mut limited = entry_reader.take(expected_size + 1);
    let copied = tokio::io::copy(&mut limited, &mut out_file)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    if copied != expected_size {
        return Err(reject(format!(
            "extracted size {copied} does not match the recorded size {expected_size}"
        )));
    }
    Ok(())
}

/// Extract a stored dist archive into `staging_dir` (created
/// here; the caller owns and removes it) under the exact
/// recorded decompressed total. Entry names were validated
/// before anything is written.
pub(super) async fn extract_dist_archive(
    zip_path: &Path,
    staging_dir: &Path,
    expected_total_size: u64,
) -> Result<(), BackupError> {
    use tokio_util::compat::FuturesAsyncReadCompatExt;

    let (mut reader, entries) = validated_dist_entries(zip_path, expected_total_size).await?;
    tokio::fs::create_dir_all(staging_dir)
        .await
        .map_err(|error| io_error(staging_dir, &error))?;
    let mut streamed_total = 0u64;
    for (index, entry) in entries.iter().enumerate() {
        let key = entry.name.strip_suffix('/').unwrap_or(&entry.name);
        let dest = staging_dir.join(key);
        if entry.is_dir {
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
            .map_err(|error| archive_error(zip_path, error))?;
        let entry_reader = entry_reader.compat();
        let mut out = File::create(&dest)
            .await
            .map_err(|error| io_error(&dest, &error))?;
        let remaining = (expected_total_size + 1).saturating_sub(streamed_total);
        let mut limited = entry_reader.take(remaining);
        let copied = tokio::io::copy(&mut limited, &mut out)
            .await
            .map_err(|error| io_error(&dest, &error))?;
        streamed_total += copied;
        if streamed_total > expected_total_size {
            return Err(archive_error(
                zip_path,
                format!("extracted size exceeds the limit of {expected_total_size} bytes"),
            ));
        }
    }
    Ok(())
}
