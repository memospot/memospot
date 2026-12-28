//! Swap legs for swap operations: move the staged binary and
//! dist into the override tree via same-directory renames, or
//! remove the whole override tree when adopting the bundled
//! server.

use super::super::download::StagedInstall;
use super::super::journal::UpdaterPaths;
use std::path::{Path, PathBuf};

/// Swap failures inside the commit funnel.
#[derive(Debug)]
pub(crate) enum SwapError {
    Io { path: PathBuf, error: String },
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, error } => {
                write!(f, "swap failed at {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for SwapError {}

fn swap_io(path: &Path, error: &std::io::Error) -> SwapError {
    SwapError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

/// Remove the whole override tree for a bundled adopt: rename
/// `active/` aside inside the updater root, then delete the
/// aside copy best-effort. The rename is the mutation — after it,
/// resolution falls through to the bundled search and no
/// half-deleted tree is ever consulted. A crash between rename
/// and delete lands in the durable journal's recovery-required
/// flow, which restores the paired backup into a fresh `active/`.
/// A stranded aside copy is invisible to resolution and wastes
/// only disk space.
pub(crate) async fn remove_override_tree(paths: &UpdaterPaths) -> Result<(), SwapError> {
    if !paths.active_dir.exists() {
        return Ok(());
    }
    let aside = paths.root.join(format!(
        "{}{}",
        super::super::journal::ADOPT_ASIDE_PREFIX,
        uuid::Uuid::new_v4().simple()
    ));
    tokio::fs::rename(&paths.active_dir, &aside)
        .await
        .map_err(|error| swap_io(&paths.active_dir, &error))?;
    let _ = tokio::fs::remove_dir_all(&aside).await;
    Ok(())
}

/// Swap the staged binary (and dist) into the override tree:
/// binary first via same-directory temp+rename, then dist via
/// aside→rename→delete-aside so a rename never targets a live
/// non-empty directory.
pub(crate) async fn swap_staged(
    paths: &UpdaterPaths,
    staged: &StagedInstall,
) -> Result<(), SwapError> {
    tokio::fs::create_dir_all(&paths.active_dir)
        .await
        .map_err(|error| swap_io(&paths.active_dir, &error))?;
    let temporary = paths
        .active_dir
        .join(format!(".memos.tmp-{}", uuid::Uuid::new_v4().simple()));
    // Every failure before the rename removes the temp copy: a
    // stranded full binary in active/ would accumulate per retry.
    let staged_copy = async {
        tokio::fs::copy(&staged.binary_path, &temporary)
            .await
            .map_err(|error| swap_io(&staged.binary_path, &error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = tokio::fs::metadata(&temporary)
                .await
                .map_err(|error| swap_io(&temporary, &error))?
                .permissions();
            permissions.set_mode(0o755);
            tokio::fs::set_permissions(&temporary, permissions)
                .await
                .map_err(|error| swap_io(&temporary, &error))?;
        }
        Ok::<(), SwapError>(())
    }
    .await;
    if let Err(error) = staged_copy {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error);
    }
    if let Err(error) = tokio::fs::rename(&temporary, &paths.active_binary).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(swap_io(&paths.active_binary, &error));
    }

    match &staged.dist_dir {
        Some(dist) => {
            let aside = paths
                .active_dir
                .join(format!(".dist.old-{}", uuid::Uuid::new_v4().simple()));
            let had_old = paths.active_dist.is_dir();
            if had_old {
                tokio::fs::rename(&paths.active_dist, &aside)
                    .await
                    .map_err(|error| swap_io(&paths.active_dist, &error))?;
            }
            match tokio::fs::rename(dist, &paths.active_dist).await {
                Ok(()) => {
                    if had_old {
                        let _ = tokio::fs::remove_dir_all(&aside).await;
                    }
                    Ok(())
                }
                Err(error) => {
                    if had_old {
                        let _ = tokio::fs::rename(&aside, &paths.active_dist).await;
                    }
                    Err(swap_io(dist, &error))
                }
            }
        }
        None => {
            if paths.active_dist.is_dir() {
                tokio::fs::remove_dir_all(&paths.active_dist)
                    .await
                    .map_err(|error| swap_io(&paths.active_dist, &error))?;
            }
            Ok(())
        }
    }
}
