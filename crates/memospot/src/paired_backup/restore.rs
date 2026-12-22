//! Verification and restore of paired backups.
//!
//! Split out of the paired-backup module root: creation and
//! listing stay there, while hash verification against the
//! manifest and the stopped-proof-gated restore live here.

use super::tree::{copy_tree, hash_file, hash_tree};
use super::{
    BackupError, DIST_DIR_NAME, PAIRED_BACKUP_SCHEMA_VERSION, PairedBackupManifest,
    RestoreDestination, StoppedProof, StoppedProofKind, file_name_of, io_error, read_manifest,
};
use std::path::{Component, Path, PathBuf};

/// Verify a paired backup against its manifest: schema supported,
/// then binary, database, and dist-tree hashes recomputed.
///
/// Returns the manifest on success.
pub async fn verify_paired_backup(
    backup_dir: &Path,
) -> Result<PairedBackupManifest, BackupError> {
    let manifest = read_manifest(backup_dir).await?;
    if manifest.schema_version > PAIRED_BACKUP_SCHEMA_VERSION {
        return Err(BackupError::UnrestorableSchema {
            found: manifest.schema_version,
            supported: PAIRED_BACKUP_SCHEMA_VERSION,
        });
    }
    if manifest.schema_version != PAIRED_BACKUP_SCHEMA_VERSION {
        return Err(BackupError::ManifestCorrupt {
            dir: backup_dir.to_path_buf(),
            error: format!("unsupported schema version {}", manifest.schema_version),
        });
    }

    verify_file(
        backup_dir,
        &manifest.binary.file_name,
        &manifest.binary.sha256,
        "binary",
    )
    .await?;
    if let Some(database) = &manifest.database {
        verify_file(
            backup_dir,
            &database.file_name,
            &database.sha256,
            "database",
        )
        .await?;
    }
    if let Some(dist) = &manifest.dist {
        let dist_dir = backup_dir.join(DIST_DIR_NAME);
        if !dist_dir.is_dir() {
            return Err(BackupError::ArtifactMissing(dist_dir));
        }
        let (file_count, total_size, tree_hash) = hash_tree(&dist_dir).await?;
        if file_count != dist.file_count || total_size != dist.total_size {
            return Err(BackupError::HashMismatch {
                artifact: "dist",
                expected: format!("{} files, {} bytes", dist.file_count, dist.total_size),
                actual: format!("{file_count} files, {total_size} bytes"),
            });
        }
        if tree_hash != dist.tree_hash {
            return Err(BackupError::HashMismatch {
                artifact: "dist",
                expected: dist.tree_hash.clone(),
                actual: tree_hash,
            });
        }
    }
    Ok(manifest)
}

/// Join a manifest-recorded artifact name onto its backup
/// directory, rejecting anything that is not a plain file name.
///
/// Manifests are data, not trusted code: an absolute name, a
/// Windows drive prefix (`C:evil`, which `join` would treat as
/// replacing the base), or anything that is not exactly one
/// normal component must never let verify/restore read outside
/// the backup directory (the recorded hash is
/// attacker-satisfiable, so it proves nothing about location).
/// The check is platform-aware: a backslash is an ordinary
/// filename character on Unix and a separator on Windows, and
/// `components()` on the host platform decides either way.
pub(super) fn artifact_path(
    backup_dir: &Path,
    file_name: &str,
) -> Result<PathBuf, BackupError> {
    let candidate = Path::new(file_name);
    let mut components = candidate.components();
    let is_single_normal =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if candidate.is_absolute() || !is_single_normal {
        return Err(BackupError::InvalidArtifactName(file_name.to_string()));
    }
    Ok(backup_dir.join(file_name))
}

async fn verify_file(
    backup_dir: &Path,
    file_name: &str,
    expected_sha256: &str,
    artifact: &'static str,
) -> Result<(), BackupError> {
    let path = artifact_path(backup_dir, file_name)?;
    if !path.is_file() {
        return Err(BackupError::ArtifactMissing(path));
    }
    let actual = hash_file(&path).await?;
    if actual != expected_sha256 {
        return Err(BackupError::HashMismatch {
            artifact,
            expected: expected_sha256.to_string(),
            actual,
        });
    }
    Ok(())
}

/// Copy a file to its staged sibling temp path in the destination
/// directory, returning the temp path. The destination itself is
/// untouched until the commit rename.
pub(super) async fn stage_copy(
    source: &Path,
    destination: &Path,
) -> Result<PathBuf, BackupError> {
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_error(parent, &error))?;
    }
    let file_name = file_name_of(destination).unwrap_or_else(|_| "artifact".to_string());
    let staged = destination.with_file_name(format!(".restore-{file_name}.tmp"));
    let _ = tokio::fs::remove_file(&staged).await;
    if let Err(error) = tokio::fs::copy(source, &staged).await {
        let _ = tokio::fs::remove_file(&staged).await;
        return Err(io_error(source, &error));
    }
    Ok(staged)
}

/// Copy a current destination aside so a failed commit can put it
/// back. Any previous aside is replaced first.
pub(super) async fn copy_aside(source: &Path, aside: &Path) -> Result<(), BackupError> {
    if aside.exists() {
        if aside.is_dir() {
            tokio::fs::remove_dir_all(aside)
                .await
                .map_err(|error| io_error(aside, &error))?;
        } else {
            remove_file_required(aside).await?;
        }
    }
    if source.is_dir() {
        copy_tree(source, aside).await
    } else {
        if let Some(parent) = aside.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| io_error(parent, &error))?;
        }
        tokio::fs::copy(source, aside)
            .await
            .map_err(|error| io_error(source, &error))?;
        Ok(())
    }
}

pub(super) async fn remove_path_best_effort(path: &Path) {
    if path.is_dir() {
        let _ = tokio::fs::remove_dir_all(path).await;
    } else {
        let _ = tokio::fs::remove_file(path).await;
    }
}

/// Remove copied-aside destination snapshots (best effort).
///
/// Called on every abort path after staging began, so a failed
/// restore leaves no hidden copies of the previous
/// binary/database/dist behind.
pub(super) async fn remove_asides(paths: &[PathBuf]) {
    for path in paths {
        remove_path_best_effort(path).await;
    }
}

/// Delete one destination path (file or tree), tolerating absence.
async fn remove_path_required(path: &Path) -> Result<(), BackupError> {
    if path.is_dir() {
        match tokio::fs::remove_dir_all(path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(path, &error)),
        }
    } else {
        remove_file_required(path).await
    }
}

/// Roll a failed commit back to the copied-aside destinations, in
/// reverse commit order. Artifacts never attempted are untouched;
/// artifacts with no previous content are removed.
///
/// Every attempted step runs even after a failure; the first
/// failure is returned so the caller can surface the combined
/// error and preserve the aside copies as the only pre-restore
/// record instead of deleting them.
async fn rollback_commit(
    destination: &RestoreDestination,
    binary_aside: &Option<PathBuf>,
    database_aside: &Option<PathBuf>,
    dist_aside: &Option<PathBuf>,
    attempted: (bool, bool, bool),
) -> Result<(), BackupError> {
    let mut failure: Option<BackupError> = None;
    if attempted.2 {
        if let Err(error) = remove_path_required(&destination.override_dist_path).await {
            failure.get_or_insert(error);
        }
        if let Some(aside) = dist_aside
            && let Err(error) = copy_tree(aside, &destination.override_dist_path).await
        {
            failure.get_or_insert(error);
        }
    }
    if attempted.1 {
        let rolled_back = match database_aside {
            Some(aside) => replace_file(aside, &destination.database_path).await,
            None => remove_file_required(&destination.database_path).await,
        };
        if let Err(error) = rolled_back {
            failure.get_or_insert(error);
        }
    }
    if attempted.0 {
        let rolled_back = match binary_aside {
            Some(aside) => replace_file(aside, &destination.override_binary_path).await,
            None => remove_file_required(&destination.override_binary_path).await,
        };
        if let Err(error) = rolled_back {
            failure.get_or_insert(error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Replace one file destination from a backup copy via a temp
/// sibling rename in the destination directory.
pub(super) async fn replace_file(source: &Path, destination: &Path) -> Result<(), BackupError> {
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_error(parent, &error))?;
    }
    let file_name = file_name_of(destination).unwrap_or_else(|_| "artifact".to_string());
    let temporary = destination.with_file_name(format!(".restore-{file_name}.tmp"));
    let _ = tokio::fs::remove_file(&temporary).await;
    if let Err(error) = tokio::fs::copy(source, &temporary).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(io_error(source, &error));
    }
    if let Err(error) = tokio::fs::rename(&temporary, destination).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(io_error(destination, &error));
    }
    Ok(())
}

/// One sidecar moved aside for the restore commit, with both
/// paths so an uncommitted restore can roll it back.
pub(super) struct StagedSidecar {
    pub(super) original: PathBuf,
    pub(super) staged: PathBuf,
}

/// Move one sidecar aside to its staged sibling path, if present.
///
/// Staging happens before the database is committed: a failure to
/// move a locked sidecar aside aborts the restore with the
/// destination untouched, and after the commit the staged names
/// (`-wal.restore-old`) are never replayed by SQLite — unlike a
/// stale `-wal` left in place, which would replay over the
/// restored database on next open.
pub(super) async fn stage_sidecar(path: &Path) -> Result<Option<StagedSidecar>, BackupError> {
    let file_name = file_name_of(path)?;
    let staged = path.with_file_name(format!("{file_name}.restore-old"));
    // A stale staged copy from an earlier committed failure is
    // removed whether or not the original currently exists, so a
    // retry always starts from a clean staging area.
    if staged.exists() {
        remove_file_required(&staged).await?;
    }
    if !path.exists() {
        return Ok(None);
    }
    tokio::fs::rename(path, &staged)
        .await
        .map_err(|error| io_error(path, &error))?;
    Ok(Some(StagedSidecar {
        original: path.to_path_buf(),
        staged,
    }))
}

/// Roll staged sidecars back to their original names.
///
/// Continues past individual failures and returns the first: a
/// sidecar that cannot move back stays under its quarantined
/// `.restore-old` name (never replayed by SQLite) for the next
/// restore's staging cleanup. Pre-commit abort callers discard
/// the result with `let _` because their primary staging error is
/// what returns, and the quarantined copy is preserved either
/// way; only the commit-error path surfaces it (combined with
/// the commit error, asides preserved).
pub(super) async fn restore_staged_sidecars(
    staged: &[StagedSidecar],
) -> Result<(), BackupError> {
    let mut failure: Option<BackupError> = None;
    for sidecar in staged {
        if let Err(error) = tokio::fs::rename(&sidecar.staged, &sidecar.original).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            failure.get_or_insert_with(|| io_error(&sidecar.staged, &error));
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Abort a restore whose commit never ran: roll staged sidecars
/// back and surface their failure combined with the primary
/// staging error. A sidecar that cannot move back stays
/// quarantined under its `.restore-old` name (preserved, never
/// replayed) instead of being silently dropped.
pub(super) async fn abort_restore(
    primary: BackupError,
    staged: &[StagedSidecar],
    backup_dir: &Path,
) -> BackupError {
    match restore_staged_sidecars(staged).await {
        Ok(()) => primary,
        Err(sidecar_error) => BackupError::Io {
            path: backup_dir.to_path_buf(),
            error: format!(
                "{primary}; sidecar rollback failed: {sidecar_error}; \
                 staged sidecars preserved in *.restore-old files"
            ),
        },
    }
}

/// Delete one file, tolerating absence.
///
/// A failed deletion is an error, never swallowed: a stale `-wal`
/// surviving restore would replay over the restored database on
/// next open, and a failed absent-database deletion would
/// resurrect the stale database. Restore is idempotent, so the
/// caller may retry.
pub(super) async fn remove_file_required(path: &Path) -> Result<(), BackupError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(path, &error)),
    }
}

/// Restore a paired backup and return its manifest.
///
/// Requires a [`StoppedProof`] (enforced by the signature) and a
/// destination database path equal to the manifest's recorded
/// source (checked before anything is replaced). Hashes are
/// verified first; any mismatch refuses with destinations
/// untouched. Everything is staged before committing — new
/// artifacts copied to temp siblings, current destinations copied
/// aside, sidecars renamed aside — so a failure before the commit
/// leaves destinations untouched, and a commit failure rolls
/// every attempted artifact back from its aside copy instead of
/// leaving a mismatched binary/database/dist pair. Binary always
/// lands in the override location; database presence replaces the
/// source database and deletes `-wal`/`-shm`, absence deletes all
/// three; dist presence replaces the override tree, absence
/// deletes it. The backup directory is only read.
pub async fn restore_paired_backup(
    backup_dir: &Path,
    destination: &RestoreDestination,
    proof: StoppedProof,
) -> Result<PairedBackupManifest, BackupError> {
    match proof.kind() {
        StoppedProofKind::CleanStopVerifiedCheckpoint
        | StoppedProofKind::VerifiedNotRunning
        | StoppedProofKind::RecoveryClear(_)
        | StoppedProofKind::ScanVerified(_) => {}
    }

    let manifest = verify_paired_backup(backup_dir).await?;

    if !crate::startup::same_path(&destination.database_path, &manifest.source_db_path) {
        return Err(BackupError::DatabasePathDrift {
            destination: destination.database_path.clone(),
            source: manifest.source_db_path.clone(),
        });
    }

    // Stage everything before committing: new artifacts are
    // copied to temp siblings, current destinations are copied
    // aside, and sidecars are renamed aside. Any failure before
    // the commit renames leaves destinations untouched; a commit
    // failure rolls every attempted artifact back from its aside
    // copy, so a failed restore never leaves a mismatched
    // binary/database/dist pair.
    let wal = destination.database_path.with_extension("db-wal");
    let shm = destination.database_path.with_extension("db-shm");
    let mut staged_sidecars: Vec<StagedSidecar> = Vec::new();
    for sidecar_path in [&wal, &shm] {
        match stage_sidecar(sidecar_path).await {
            Ok(Some(staged)) => staged_sidecars.push(staged),
            Ok(None) => {}
            Err(error) => {
                return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
            }
        }
    }

    let binary_stage = match stage_copy(
        &artifact_path(backup_dir, &manifest.binary.file_name)?,
        &destination.override_binary_path,
    )
    .await
    {
        Ok(staged) => staged,
        Err(error) => {
            return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
        }
    };
    // The override must be executable to be resolved at all: a
    // backup whose binary copy lost its mode bits (restored
    // from elsewhere) would otherwise be silently ignored in
    // favor of a bundled or system binary. Mirror the install
    // swap leg's chmod on the staged copy before commit.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let chmodded = async {
            let mut permissions = tokio::fs::metadata(&binary_stage)
                .await
                .map_err(|error| io_error(&binary_stage, &error))?
                .permissions();
            permissions.set_mode(0o755);
            tokio::fs::set_permissions(&binary_stage, permissions)
                .await
                .map_err(|error| io_error(&binary_stage, &error))
        }
        .await;
        if let Err(error) = chmodded {
            return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
        }
    }
    let database_stage = match &manifest.database {
        Some(database) => match stage_copy(
            &artifact_path(backup_dir, &database.file_name)?,
            &destination.database_path,
        )
        .await
        {
            Ok(staged) => Some(staged),
            Err(error) => {
                let _ = tokio::fs::remove_file(&binary_stage).await;
                return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
            }
        },
        None => None,
    };
    let dist_stage = match &manifest.dist {
        Some(_) => {
            let temporary = destination
                .override_dist_path
                .with_file_name(".restore-dist.tmp");
            let _ = tokio::fs::remove_dir_all(&temporary).await;
            match copy_tree(&backup_dir.join(DIST_DIR_NAME), &temporary).await {
                Ok(()) => Some(temporary),
                Err(error) => {
                    let _ = tokio::fs::remove_dir_all(&temporary).await;
                    let _ = tokio::fs::remove_file(&binary_stage).await;
                    if let Some(stage) = &database_stage {
                        let _ = tokio::fs::remove_file(stage).await;
                    }
                    return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
                }
            }
        }
        None => None,
    };

    let binary_aside_path = destination
        .override_binary_path
        .with_file_name(".restore-binary.old");
    let database_aside_path = destination.database_path.with_file_name(".restore-db.old");
    let dist_aside_path = destination
        .override_dist_path
        .with_file_name(".restore-dist.old");
    let binary_aside = if destination.override_binary_path.exists() {
        match copy_aside(&destination.override_binary_path, &binary_aside_path).await {
            Ok(()) => Some(binary_aside_path.clone()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&binary_stage).await;
                if let Some(stage) = &database_stage {
                    let _ = tokio::fs::remove_file(stage).await;
                }
                if let Some(stage) = &dist_stage {
                    let _ = tokio::fs::remove_dir_all(stage).await;
                }
                remove_asides(std::slice::from_ref(&binary_aside_path)).await;
                return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
            }
        }
    } else {
        None
    };
    let database_aside = if destination.database_path.exists() {
        match copy_aside(&destination.database_path, &database_aside_path).await {
            Ok(()) => Some(database_aside_path.clone()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&binary_stage).await;
                if let Some(stage) = &database_stage {
                    let _ = tokio::fs::remove_file(stage).await;
                }
                if let Some(stage) = &dist_stage {
                    let _ = tokio::fs::remove_dir_all(stage).await;
                }
                remove_asides(&[binary_aside_path.clone(), database_aside_path.clone()]).await;
                return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
            }
        }
    } else {
        None
    };
    let dist_aside = if destination.override_dist_path.exists() {
        match copy_aside(&destination.override_dist_path, &dist_aside_path).await {
            Ok(()) => Some(dist_aside_path.clone()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&binary_stage).await;
                if let Some(stage) = &database_stage {
                    let _ = tokio::fs::remove_file(stage).await;
                }
                if let Some(stage) = &dist_stage {
                    let _ = tokio::fs::remove_dir_all(stage).await;
                }
                remove_asides(&[
                    binary_aside_path.clone(),
                    database_aside_path.clone(),
                    dist_aside_path.clone(),
                ])
                .await;
                return Err(abort_restore(error, &staged_sidecars, backup_dir).await);
            }
        }
    } else {
        None
    };

    let mut attempted = (false, false, false);
    let commit = async {
        attempted.0 = true;
        tokio::fs::rename(&binary_stage, &destination.override_binary_path)
            .await
            .map_err(|error| io_error(&destination.override_binary_path, &error))?;
        attempted.1 = true;
        match &database_stage {
            Some(stage) => {
                tokio::fs::rename(stage, &destination.database_path)
                    .await
                    .map_err(|error| io_error(&destination.database_path, &error))?;
            }
            None => {
                remove_file_required(&destination.database_path).await?;
            }
        }
        attempted.2 = true;
        match &dist_stage {
            Some(stage) => {
                if destination.override_dist_path.exists() {
                    remove_path_best_effort(&destination.override_dist_path).await;
                }
                tokio::fs::rename(stage, &destination.override_dist_path)
                    .await
                    .map_err(|error| io_error(&destination.override_dist_path, &error))?;
            }
            None => {
                let target = &destination.override_dist_path;
                if target.exists() {
                    if target.is_dir() {
                        tokio::fs::remove_dir_all(target)
                            .await
                            .map_err(|error| io_error(target, &error))?;
                    } else {
                        remove_file_required(target).await?;
                    }
                }
            }
        }
        Ok::<(), BackupError>(())
    }
    .await;

    if let Err(error) = commit {
        // Staged new-artifact temps are copies of backup artifacts,
        // never sole copies: always safe to drop.
        let _ = tokio::fs::remove_file(&binary_stage).await;
        if let Some(stage) = &database_stage {
            let _ = tokio::fs::remove_file(stage).await;
        }
        if let Some(stage) = &dist_stage {
            let _ = tokio::fs::remove_dir_all(stage).await;
        }
        match rollback_commit(
            destination,
            &binary_aside,
            &database_aside,
            &dist_aside,
            attempted,
        )
        .await
        {
            Ok(()) => match restore_staged_sidecars(&staged_sidecars).await {
                Ok(()) => {
                    remove_asides(&[
                        binary_aside_path.clone(),
                        database_aside_path.clone(),
                        dist_aside_path.clone(),
                    ])
                    .await;
                    return Err(error);
                }
                Err(sidecar_error) => {
                    return Err(BackupError::Io {
                        path: backup_dir.to_path_buf(),
                        error: format!(
                            "{error}; sidecar rollback failed: {sidecar_error}; \
                             pre-restore copies preserved in .restore-*.old aside files"
                        ),
                    });
                }
            },
            Err(rollback_error) => {
                return Err(BackupError::Io {
                    path: backup_dir.to_path_buf(),
                    error: format!(
                        "{error}; rollback failed: {rollback_error}; \
                         pre-restore copies preserved in .restore-*.old aside files"
                    ),
                });
            }
        }
    }

    for aside in [&binary_aside, &database_aside, &dist_aside]
        .into_iter()
        .flatten()
    {
        remove_path_best_effort(aside).await;
    }
    // The commit succeeded: staged sidecars sit under
    // non-replayable names, so deleting them is cleanup only —
    // a failure here must not report a failed restore. A later
    // restore's staging removes any residue.
    for sidecar in &staged_sidecars {
        let _ = remove_file_required(&sidecar.staged).await;
    }

    Ok(manifest)
}
