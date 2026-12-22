//! Download, checksum gate, and extraction staging.
//!
//! Streams the chosen asset into `server-updater/staging/<uuid>/`
//! while the running server stays untouched, verifies the release
//! checksum (pausing for explicit confirmation when no usable
//! entry exists), and extracts the staged binary + sibling dist.
//! Every failure path deletes the staging directory.

#[cfg(test)]
mod tests;

use super::archive::{self, ArchiveError};
use super::github::{GitHubError, GitHubPort, ProgressFn};
use super::journal::UpdaterPaths;
use super::release::{ChecksumLookup, lookup_checksum};
use super::session::{ConfirmOutcome, OperationPhase, ServerUpdaterSession};
use crate::paired_backup::hash_file;
use crate::runtime_config::AppState;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A staged, checksum-verified install ready to swap in.
#[derive(Debug)]
pub(crate) struct StagedInstall {
    pub binary_path: PathBuf,
    pub dist_dir: Option<PathBuf>,
    pub binary_sha256: String,
    pub asset_name: String,
    pub staging_dir: PathBuf,
}

/// Download/extraction failures before the commit point.
#[derive(Debug)]
pub(crate) enum PrepareError {
    GitHub(GitHubError),
    Archive(ArchiveError),
    ChecksumMismatch,
    ChecksumConflict,
    InsufficientSpace { needed: u64, available: u64 },
    Cancelled,
    Io { path: PathBuf, error: String },
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GitHub(error) => write!(f, "{error}"),
            Self::Archive(error) => write!(f, "{error}"),
            Self::ChecksumMismatch => {
                write!(
                    f,
                    "downloaded asset checksum does not match the release checksum"
                )
            }
            Self::ChecksumConflict => {
                write!(
                    f,
                    "release checksum file lists conflicting hashes for the asset"
                )
            }
            Self::InsufficientSpace { needed, available } => write!(
                f,
                "not enough free space to stage the update (need {needed} bytes, {available} available)"
            ),
            Self::Cancelled => write!(f, "download cancelled"),
            Self::Io { path, error } => {
                write!(f, "failed to stage download at {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for PrepareError {}

impl From<GitHubError> for PrepareError {
    fn from(error: GitHubError) -> Self {
        match error {
            GitHubError::Cancelled => Self::Cancelled,
            other => Self::GitHub(other),
        }
    }
}

impl From<ArchiveError> for PrepareError {
    fn from(error: ArchiveError) -> Self {
        match error {
            ArchiveError::Cancelled => Self::Cancelled,
            other => Self::Archive(other),
        }
    }
}

fn prepare_io(path: &Path, error: &std::io::Error) -> PrepareError {
    PrepareError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

/// Free bytes on the mount holding `dir`, when the mount can be
/// identified. `None` asks the caller to proceed without a
/// pre-check rather than guess.
fn free_space_at(dir: &Path) -> Option<u64> {
    let canonical = std::fs::canonicalize(dir).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|disk| canonical.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| disk.available_space())
}

/// Download + verify + extract one validated release asset.
/// `asset` must already have been resolved server-side against
/// the re-fetched release.
pub(crate) async fn prepare_staged(
    state: &AppState,
    session: &ServerUpdaterSession,
    github: &dyn GitHubPort,
    paths: &UpdaterPaths,
    asset: &super::github::AssetInfo,
    checksum_asset: Option<&super::github::AssetInfo>,
) -> Result<StagedInstall, PrepareError> {
    let staging_dir = paths
        .staging_dir
        .join(uuid::Uuid::new_v4().simple().to_string());
    tokio::fs::create_dir_all(&staging_dir)
        .await
        .map_err(|error| prepare_io(&staging_dir, &error))?;

    let staged =
        prepare_inner(state, session, github, asset, checksum_asset, &staging_dir).await;
    match staged {
        Ok(staged) => Ok(staged),
        Err(error) => {
            let _ = tokio::fs::remove_dir_all(&staging_dir).await;
            Err(error)
        }
    }
}

async fn prepare_inner(
    state: &AppState,
    session: &ServerUpdaterSession,
    github: &dyn GitHubPort,
    asset: &super::github::AssetInfo,
    checksum_asset: Option<&super::github::AssetInfo>,
    staging_dir: &Path,
) -> Result<StagedInstall, PrepareError> {
    let needed = asset
        .size
        .saturating_add(crate::zip::extraction_cap(asset.size));
    if let Some(available) = free_space_at(staging_dir)
        && available < needed
    {
        return Err(PrepareError::InsufficientSpace { needed, available });
    }

    let session_progress_ = session.clone();
    let progress: ProgressFn = Arc::new(move |received, total| {
        session_progress_.progress(received, total);
    });
    let session_cancel_ = session.clone();
    let state_cancel_ = state.clone();
    let is_cancelled: super::github::CancelFn =
        Arc::new(move || session_cancel_.is_cancelled() || state_cancel_.is_shutting_down());

    session.set_phase(OperationPhase::Downloading);
    session.log(format!("downloading {} ({} bytes)", asset.name, asset.size));
    let asset_file_name = Path::new(&asset.name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| asset.name.clone());
    let archive_path = staging_dir.join(&asset_file_name);
    github
        .download(
            &asset.download_url,
            &archive_path,
            asset.size,
            progress.clone(),
            is_cancelled.clone(),
        )
        .await?;

    // Checksum gate.
    let checksum_text = match checksum_asset {
        Some(checksum) => {
            let checksum_path = staging_dir.join("checksum.txt");
            github
                .download(
                    &checksum.download_url,
                    &checksum_path,
                    checksum.size,
                    Arc::new(|_, _| {}),
                    is_cancelled.clone(),
                )
                .await?;
            Some(
                tokio::fs::read_to_string(&checksum_path)
                    .await
                    .map_err(|error| prepare_io(&checksum_path, &error))?,
            )
        }
        None => None,
    };
    let confirmed_without_checksum = match checksum_text.as_deref() {
        Some(text) => match lookup_checksum(text, &asset.name) {
            ChecksumLookup::Found(expected) => {
                let actual =
                    hash_file(&archive_path)
                        .await
                        .map_err(|error| PrepareError::Io {
                            path: archive_path.clone(),
                            error: error.to_string(),
                        })?;
                if !actual.eq_ignore_ascii_case(&expected) {
                    return Err(PrepareError::ChecksumMismatch);
                }
                session.log(format!(
                    "checksum verified for {} (sha256:{})",
                    asset.name,
                    &actual[..12]
                ));
                false
            }
            ChecksumLookup::Conflict => return Err(PrepareError::ChecksumConflict),
            ChecksumLookup::Missing => true,
        },
        None => true,
    };
    if confirmed_without_checksum {
        session.set_awaiting_confirmation();
        session.log(format!(
            "no usable checksum for {}; waiting for confirmation",
            asset.name
        ));
        match session.wait_confirmation().await {
            ConfirmOutcome::Confirmed => {
                session.log("proceeding without checksum verification".to_string());
            }
            ConfirmOutcome::Cancelled => return Err(PrepareError::Cancelled),
        }
    }

    session.set_phase(OperationPhase::Extracting);
    let extracted = archive::extract(
        &archive_path,
        staging_dir,
        asset.size,
        &session.cancel_flag(),
    )
    .await?;

    let binary_sha256 =
        hash_file(&extracted.binary_path)
            .await
            .map_err(|error| PrepareError::Io {
                path: extracted.binary_path.clone(),
                error: error.to_string(),
            })?;
    session.log(format!(
        "staged {} (sha256:{})",
        asset.name,
        &binary_sha256[..12]
    ));

    #[cfg(target_os = "macos")]
    {
        // Best-effort quarantine removal so Gatekeeper does not
        // block the swapped-in binary on first spawn.
        let binary_path = extracted.binary_path.to_string_lossy().into_owned();
        let _ = tokio::process::Command::new("xattr")
            .args(["-d", "com.apple.quarantine", binary_path.as_str()])
            .output()
            .await;
    }

    Ok(StagedInstall {
        binary_path: extracted.binary_path,
        dist_dir: extracted.dist_dir,
        binary_sha256,
        asset_name: asset.name.clone(),
        staging_dir: staging_dir.to_path_buf(),
    })
}
