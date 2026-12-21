//! File hashing and tree copy/hash helpers for paired backups.
//!
//! Split out of the paired-backup module root so the root stays
//! the small interface (manifest, create/list/verify/restore)
//! while chunked hashing and recursive tree walks live here.

use super::{BackupError, io_error};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

/// SHA-256 of one file, streamed in fixed-size chunks.
pub(super) async fn hash_file(path: &Path) -> Result<String, BackupError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|error| io_error(path, &error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .map_err(|error| io_error(path, &error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Relative paths of every regular file under `root`, sorted, with
/// `/` separators so tree hashes are platform-stable.
async fn tree_files(root: &Path) -> Result<Vec<(String, PathBuf)>, BackupError> {
    let mut files = Vec::new();
    collect_tree_files(root, root, &mut files).await?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn collect_tree_files<'a>(
    root: &'a Path,
    dir: &'a Path,
    files: &'a mut Vec<(String, PathBuf)>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), BackupError>> + Send + 'a>> {
    Box::pin(async move {
        let mut entries = tokio::fs::read_dir(dir)
            .await
            .map_err(|error| io_error(dir, &error))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| io_error(dir, &error))?
        {
            let path = entry.path();
            let file_type = entry
                .file_type()
                .await
                .map_err(|error| io_error(&path, &error))?;
            if file_type.is_dir() {
                collect_tree_files(root, &path, files).await?;
            } else {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push((relative, path));
            }
        }
        Ok(())
    })
}

/// Count, total size, and combined hash of a tree: SHA-256 over
/// one `relative-path\0file-sha256\n` line per file, sorted.
pub(super) async fn hash_tree(root: &Path) -> Result<(u64, u64, String), BackupError> {
    let files = tree_files(root).await?;
    let mut hasher = Sha256::new();
    let mut total_size = 0u64;
    for (relative, path) in &files {
        let metadata = tokio::fs::metadata(path)
            .await
            .map_err(|error| io_error(path, &error))?;
        total_size += metadata.len();
        let file_hash = hash_file(path).await?;
        hasher.update(format!("{relative}\0{file_hash}\n").as_bytes());
    }
    Ok((
        files.len() as u64,
        total_size,
        hex_lower(&hasher.finalize()),
    ))
}

/// Copy a directory tree preserving relative layout.
pub(super) fn copy_tree<'a>(
    source: &'a Path,
    destination: &'a Path,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), BackupError>> + Send + 'a>> {
    Box::pin(async move {
        tokio::fs::create_dir_all(destination)
            .await
            .map_err(|error| io_error(destination, &error))?;
        let mut entries = tokio::fs::read_dir(source)
            .await
            .map_err(|error| io_error(source, &error))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| io_error(source, &error))?
        {
            let path = entry.path();
            let target = destination.join(entry.file_name());
            if entry
                .file_type()
                .await
                .map_err(|error| io_error(&path, &error))?
                .is_dir()
            {
                copy_tree(&path, &target).await?;
            } else {
                tokio::fs::copy(&path, &target)
                    .await
                    .map_err(|error| io_error(&path, &error))?;
            }
        }
        Ok(())
    })
}
