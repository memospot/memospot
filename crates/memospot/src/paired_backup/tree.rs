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
pub(crate) async fn hash_file(path: &Path) -> Result<String, BackupError> {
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

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Relative paths of every directory and regular file under
/// `root`, each sorted, with `/` separators so tree hashes are
/// platform-stable. The root itself is not listed as a directory;
/// empty subdirectories are, so compressed archives can preserve
/// them.
pub(super) async fn tree_entries(
    root: &Path,
) -> Result<(Vec<String>, Vec<(String, PathBuf)>), BackupError> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    collect_tree_entries(root, root, &mut dirs, &mut files).await?;
    dirs.sort();
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok((dirs, files))
}

fn collect_tree_entries<'a>(
    root: &'a Path,
    dir: &'a Path,
    dirs: &'a mut Vec<String>,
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
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if file_type.is_dir() {
                dirs.push(relative);
                collect_tree_entries(root, &path, dirs, files).await?;
            } else {
                files.push((relative, path));
            }
        }
        Ok(())
    })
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
