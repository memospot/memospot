//! Paired Memos server backups: server binary, database, and web
//! `dist` tree captured together under one manifest. Every
//! artifact is stored zstd-compressed (schema 2; see
//! [`compress`]); the manifest's hashes and sizes describe the
//! decompressed bytes and each record's `stored_size` the
//! archive on disk.
//!
//! Deep module, small interface: create a paired backup, create a
//! database-only backup (the pre-migration zip format, preserved),
//! list backups, verify one backup's hashes, and restore a paired
//! backup. Callers supply already-resolved paths and versions; this
//! module owns directory layout, hashing, atomic temp-then-rename
//! writes, and the stopped proof restore requires. A paired backup
//! is complete only once its sibling temporary directory is renamed
//! into place, so incomplete temporaries are invisible to listing.
//! The backup directory is never mutated by verification or restore.

use crate::managed_server::{CheckpointOutcome, RecoveryOutcome, StopOutcome};
use crate::sqlite;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod compress;
mod listing;
mod pre_migration;
mod restore;
mod tree;

pub(crate) use listing::{PairedEntryStatus, list_all_paired_entries};

#[cfg(test)]
pub(crate) use listing::PairedEntry;

pub(crate) use pre_migration::{
    check_database_integrity, database_archive_set, extract_database_backup,
    restore_database_backup, verify_database_backup,
};

#[cfg(test)]
pub(crate) use pre_migration::DatabaseArchiveSet;

// Re-exported at the module seam for the updater's paired
// operations.
#[allow(unused_imports)]
pub use restore::{restore_paired_backup, verify_paired_backup};
pub(crate) use tree::hash_file;

#[cfg(test)]
mod tests;

use ts_rs::TS;

/// Manifest schema this build can verify and restore. Schema 2
/// stores every artifact as a zstd-compressed archive; schema 1
/// (raw, uncompressed artifact copies, never released) is
/// unsupported and lists unrestorable.
pub const PAIRED_BACKUP_SCHEMA_VERSION: u32 = 2;

const PAIRED_DIR_NAME: &str = "paired";
const MANIFEST_FILE_NAME: &str = "manifest.json";
const DIST_DIR_NAME: &str = "dist";
const DIST_ARCHIVE_NAME: &str = "dist.zst.zip";
const BACKUP_KIND: &str = "paired";

/// Where the backed-up binary came from at capture time.
#[derive(TS, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BinaryOrigin {
    /// Bundled with the Memospot install.
    Bundled,
    /// Installed under the server-updater override location.
    Override,
    /// Configured explicitly by the user.
    Explicit,
}

/// Upstream coordinates of an override-tier binary, copied from the
/// active install record when one exists; nulls otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinarySource {
    pub repo: Option<String>,
    pub asset: Option<String>,
}

/// Recorded binary artifact inside a paired backup. `sha256`
/// and `size` describe the decompressed binary (the installed
/// binary's identity); `stored_size` is its zstd archive's size
/// on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryRecord {
    pub file_name: String,
    pub sha256: String,
    pub size: u64,
    pub stored_size: u64,
}

/// Recorded database artifact inside a paired backup, with the
/// same decompressed/stored split as [`BinaryRecord`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRecord {
    pub file_name: String,
    pub sha256: String,
    pub size: u64,
    pub stored_size: u64,
}

/// Recorded `dist` tree inside a paired backup. `total_size` is
/// the decompressed tree size the `tree_hash` covers;
/// `stored_size` is the dist archive's size on disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistRecord {
    pub file_count: u64,
    pub total_size: u64,
    pub tree_hash: String,
    pub stored_size: u64,
}

/// One paired backup's manifest (`manifest.json` in its directory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedBackupManifest {
    pub schema_version: u32,
    pub backup_id: String,
    pub created_at: String,
    pub kind: String,
    pub mode: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub binary_origin: BinaryOrigin,
    pub binary_source: BinarySource,
    pub binary: BinaryRecord,
    pub database: Option<DatabaseRecord>,
    pub dist: Option<DistRecord>,
    pub source_db_path: PathBuf,
    pub source_dist_path: Option<PathBuf>,
}

/// Inputs for one paired backup creation, all already resolved by
/// the caller: `from_version` is the recorded runtime API version
/// when known (its install-record fallback is the caller's to
/// resolve), and `dist_source`, when present, is the effective
/// working directory whose `dist` tree the spawn-time resolver
/// found.
#[derive(Clone, Debug)]
pub struct CreatePairedBackup {
    pub backups_dir: PathBuf,
    pub database_path: PathBuf,
    pub binary_path: PathBuf,
    pub dist_source: Option<PathBuf>,
    pub mode: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub binary_origin: BinaryOrigin,
    pub binary_source: BinarySource,
}

/// Where a restore may write: the database must be the manifest's
/// recorded source path (drift gate); binary and dist always land
/// in the server-updater override location, never the data root.
#[derive(Clone, Debug)]
pub struct RestoreDestination {
    pub database_path: PathBuf,
    pub override_binary_path: PathBuf,
    pub override_dist_path: PathBuf,
}

/// How a journal-recovery process scan verified ownership: the
/// scan found the override process and termination by verified
/// identity confirmed it exited, or the scan found nothing and
/// nothing answers on the journal's bound port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanVerification {
    Terminated,
    AbsentNoResponder,
}

/// Proof that no managed server can still hold the database, the
/// only way a restore may proceed.
///
/// Unforgeable by construction: the kind is private and the only
/// constructors map a finished stop outcome or a startup recovery
/// outcome that is strong enough. Anything weaker maps to `None`
/// and cannot call restore at all — callers cannot fabricate a
/// proof from unit variants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoppedProof {
    kind: StoppedProofKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StoppedProofKind {
    /// A clean stop whose verifying checkpoint succeeded.
    CleanStopVerifiedCheckpoint,
    /// A stop positively verified no recorded server is running.
    VerifiedNotRunning,
    /// A startup orphan-recovery clear.
    RecoveryClear(crate::managed_server::RecoveryClearKind),
    /// A journal-recovery process scan verified no server runs
    /// the override binary (terminated by verified identity, or
    /// absent with no responder on the bound port). The variant
    /// is carried because it decides whether a server was
    /// running before the stop.
    ScanVerified(ScanVerification),
}

impl StoppedProof {
    /// Proof from a finished stop sequence, if it is strong enough.
    pub fn from_stop_outcome(outcome: &StopOutcome) -> Option<Self> {
        match outcome {
            StopOutcome::CleanStop {
                checkpoint: CheckpointOutcome::Verified,
            } => Some(Self {
                kind: StoppedProofKind::CleanStopVerifiedCheckpoint,
            }),
            StopOutcome::VerifiedNotRunning => Some(Self {
                kind: StoppedProofKind::VerifiedNotRunning,
            }),
            StopOutcome::CleanStop { .. }
            | StopOutcome::SurvivorPossible
            | StopOutcome::UnverifiedRefused => None,
        }
    }

    /// Proof from a journal-recovery process scan. The caller
    /// must have run the full proof sequence (record recovery
    /// without the `NoRecord` shortcut, scan by executable with
    /// termination by verified identity, and the bound-port
    /// responder check for the absent case); this constructor
    /// only mints, it does not re-check.
    pub(crate) fn from_scan_verification(verification: ScanVerification) -> Self {
        Self {
            kind: StoppedProofKind::ScanVerified(verification),
        }
    }

    /// Whether a server was running before the stop that minted
    /// this proof. The whole-server stop leg returns its own
    /// first-outcome capture alongside the proof (its checkpoint
    /// retry mints the proof from a later stop); this mapping is
    /// authoritative for proofs minted outside that leg.
    pub fn was_running(&self) -> bool {
        match self.kind {
            StoppedProofKind::CleanStopVerifiedCheckpoint => true,
            StoppedProofKind::VerifiedNotRunning => false,
            StoppedProofKind::RecoveryClear(
                crate::managed_server::RecoveryClearKind::TerminatedVerified,
            ) => true,
            StoppedProofKind::RecoveryClear(_) => false,
            StoppedProofKind::ScanVerified(ScanVerification::Terminated) => true,
            StoppedProofKind::ScanVerified(ScanVerification::AbsentNoResponder) => false,
        }
    }

    /// Proof from a startup recovery outcome, if it cleared with
    /// ownership resolved.
    ///
    /// Every clear kind proves no recorded server holds the
    /// database except `UnverifiableNoResponder`: identity
    /// inspection failed there, and a hung orphan answers no ping
    /// either, so that clear can never become a proof. Callers
    /// that need the stricter journal rule (where even
    /// `NoRecord` never proves) check the clear kind first.
    pub fn from_recovery_outcome(outcome: &RecoveryOutcome) -> Option<Self> {
        match outcome.clear_kind() {
            Some(crate::managed_server::RecoveryClearKind::UnverifiableNoResponder) | None => {
                None
            }
            Some(kind) => Some(Self {
                kind: StoppedProofKind::RecoveryClear(kind),
            }),
        }
    }

    /// The proof's kind, for this module's own tests (child test
    /// modules keep private access per repo standards). The kind
    /// itself stays private: no constructor accepts it from
    /// outside the outcome-mapping constructors above.
    fn kind(&self) -> StoppedProofKind {
        self.kind
    }
}

/// One listed paired backup. Unsupported-schema backups list as
/// unrestorable instead of being hidden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupListing {
    pub backup_id: String,
    pub dir: PathBuf,
    pub created_at: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub schema_version: u32,
    pub restorable: bool,
}

/// Paired-backup failures. Directory preparation failures are typed
/// errors here, never panic dialogs: callers decide presentation.
#[derive(Debug)]
pub enum BackupError {
    DirectoryCreate {
        path: PathBuf,
        error: String,
    },
    DirectoryNotADirectory(PathBuf),
    DirectoryNotWritable {
        path: PathBuf,
        error: String,
    },
    ActiveBinaryMissing(PathBuf),
    CheckpointFailed {
        path: PathBuf,
        error: String,
    },
    ArtifactMissing(PathBuf),
    InvalidArtifactName(String),
    ManifestMissing(PathBuf),
    ManifestCorrupt {
        dir: PathBuf,
        error: String,
    },
    UnrestorableSchema {
        found: u32,
        supported: u32,
    },
    HashMismatch {
        artifact: &'static str,
        expected: String,
        actual: String,
    },
    DistSourceMissing(PathBuf),
    DatabasePathDrift {
        destination: PathBuf,
        source: PathBuf,
    },
    Io {
        path: PathBuf,
        error: String,
    },
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DirectoryCreate { path, error } => write!(
                f,
                "unable to create backup directory {}: {error}",
                path.display()
            ),
            Self::DirectoryNotADirectory(path) => {
                write!(f, "backup path is not a directory: {}", path.display())
            }
            Self::DirectoryNotWritable { path, error } => write!(
                f,
                "backup directory {} is not writable: {error}",
                path.display()
            ),
            Self::ActiveBinaryMissing(path) => {
                write!(f, "active Memos binary not found: {}", path.display())
            }
            Self::CheckpointFailed { path, error } => write!(
                f,
                "database checkpoint failed for {}: {error}",
                path.display()
            ),
            Self::ArtifactMissing(path) => {
                write!(f, "backup artifact is missing: {}", path.display())
            }
            Self::InvalidArtifactName(file_name) => write!(
                f,
                "backup manifest artifact name is not a plain file name: {file_name}"
            ),
            Self::ManifestMissing(path) => {
                write!(f, "backup manifest is missing in {}", path.display())
            }
            Self::ManifestCorrupt { dir, error } => write!(
                f,
                "backup manifest in {} is corrupt: {error}",
                dir.display()
            ),
            Self::UnrestorableSchema { found, supported } => write!(
                f,
                "backup schema version {found} is not supported by this build (supported version {supported})"
            ),
            Self::HashMismatch {
                artifact,
                expected,
                actual,
            } => write!(
                f,
                "backup {artifact} hash mismatch: expected {expected}, found {actual}"
            ),
            Self::DistSourceMissing(path) => {
                write!(f, "dist source has no dist tree: {}", path.display())
            }
            Self::DatabasePathDrift {
                destination,
                source,
            } => write!(
                f,
                "restore destination database {} does not match backup source {}",
                destination.display(),
                source.display()
            ),
            Self::Io { path, error } => {
                write!(f, "backup operation failed at {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for BackupError {}

fn io_error(path: &Path, error: &std::io::Error) -> BackupError {
    BackupError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

/// The `paired/` directory inside a resolved backups directory.
fn paired_dir(backups_dir: &Path) -> PathBuf {
    backups_dir.join(PAIRED_DIR_NAME)
}

/// Ensure a directory exists, is a directory, and is writable.
fn ensure_directory(path: &Path) -> Result<(), BackupError> {
    if !path.exists() {
        std::fs::create_dir_all(path).map_err(|error| BackupError::DirectoryCreate {
            path: path.to_path_buf(),
            error: error.to_string(),
        })?;
    }
    if !path.is_dir() {
        return Err(BackupError::DirectoryNotADirectory(path.to_path_buf()));
    }
    crate::init::check_writable(path).map_err(|error| BackupError::DirectoryNotWritable {
        path: path.to_path_buf(),
        error: error.to_string(),
    })?;
    Ok(())
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn version_segment(version: &Option<String>) -> String {
    match version {
        None => "unknown".to_string(),
        Some(version) => {
            let segment: String = version
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                        ch
                    } else {
                        '-'
                    }
                })
                .collect();
            if segment.is_empty() {
                "unknown".to_string()
            } else {
                segment
            }
        }
    }
}

fn random_hex6() -> String {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    format!("{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2])
}

fn file_name_of(path: &Path) -> Result<String, BackupError> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| BackupError::Io {
            path: path.to_path_buf(),
            error: "path has no file name".to_string(),
        })
}

/// Create one paired backup and return its manifest.
///
/// The `paired/` directory is ensured regardless of backup
/// settings. Capture requires the active binary; the database is
/// captured only when present, after a verifying checkpoint, as
/// the main file alone. Binary, database, and dist are stored
/// as zstd-compressed archives. Everything is written to a sibling
/// temporary directory and renamed into place only when complete;
/// a failure removes the temporary and leaves no listed backup.
pub async fn create_paired_backup(
    request: &CreatePairedBackup,
) -> Result<PairedBackupManifest, BackupError> {
    let paired = paired_dir(&request.backups_dir);
    ensure_directory(&paired)?;

    if !request.binary_path.is_file() {
        return Err(BackupError::ActiveBinaryMissing(
            request.binary_path.clone(),
        ));
    }
    let database_present = request.database_path.is_file();
    if database_present {
        sqlite::checkpoint_verified(&request.database_path)
            .await
            .map_err(|error| BackupError::CheckpointFailed {
                path: request.database_path.clone(),
                error: error.to_string(),
            })?;
    }

    let binary_file_name = file_name_of(&request.binary_path)?;
    let stamp = jiff::ZonedDateTime::now()
        .strftime("%Y%m%d%H%M%S")
        .to_string();
    let backup_id = format!(
        "paired-{stamp}-{}-{}-{}",
        version_segment(&request.from_version),
        version_segment(&request.to_version),
        random_hex6()
    );
    let temporary = paired.join(format!(".tmp-{backup_id}"));
    let destination = paired.join(&backup_id);

    let build = async {
        if temporary.exists() {
            tokio::fs::remove_dir_all(&temporary)
                .await
                .map_err(|error| io_error(&temporary, &error))?;
        }
        tokio::fs::create_dir_all(&temporary)
            .await
            .map_err(|error| io_error(&temporary, &error))?;

        // Compress into the temporary archives while hashing the
        // bytes fed to the compressor, never re-reading sources
        // after the fact: a source changing during capture must
        // not leave a manifest that describes different bytes
        // than the backup holds.
        let binary_archive = Box::pin(compress::write_compressed_file(
            &request.binary_path,
            &temporary.join(compress::stored_file_name(&binary_file_name)),
            &binary_file_name,
        ))
        .await?;
        let binary = BinaryRecord {
            sha256: binary_archive.sha256,
            size: binary_archive.size,
            stored_size: binary_archive.stored_size,
            file_name: binary_file_name,
        };

        let database = if database_present {
            let file_name = file_name_of(&request.database_path)?;
            let database_archive = Box::pin(compress::write_compressed_file(
                &request.database_path,
                &temporary.join(compress::stored_file_name(&file_name)),
                &file_name,
            ))
            .await?;
            Some(DatabaseRecord {
                sha256: database_archive.sha256,
                size: database_archive.size,
                stored_size: database_archive.stored_size,
                file_name,
            })
        } else {
            None
        };

        let (dist, source_dist_path) = match &request.dist_source {
            Some(source) => {
                let source_dist = source.join(DIST_DIR_NAME);
                if !source_dist.is_dir() {
                    return Err(BackupError::DistSourceMissing(source_dist));
                }
                let dist = Box::pin(compress::write_dist_archive(
                    &source_dist,
                    &temporary.join(DIST_ARCHIVE_NAME),
                ))
                .await?;
                (Some(dist), Some(absolute(&source_dist)))
            }
            None => (None, None),
        };

        let manifest = PairedBackupManifest {
            schema_version: PAIRED_BACKUP_SCHEMA_VERSION,
            backup_id: backup_id.clone(),
            created_at: jiff::Timestamp::now().to_string(),
            kind: BACKUP_KIND.to_string(),
            mode: request.mode.clone(),
            from_version: request.from_version.clone(),
            to_version: request.to_version.clone(),
            binary_origin: request.binary_origin,
            binary_source: request.binary_source.clone(),
            binary,
            database,
            dist,
            source_db_path: absolute(&request.database_path),
            source_dist_path,
        };
        let manifest_path = temporary.join(MANIFEST_FILE_NAME);
        let text =
            serde_json::to_string_pretty(&manifest).map_err(|error| BackupError::Io {
                path: manifest_path.clone(),
                error: error.to_string(),
            })?;
        tokio::fs::write(&manifest_path, text)
            .await
            .map_err(|error| io_error(&manifest_path, &error))?;
        Ok(manifest)
    }
    .await;

    match build {
        Ok(manifest) => match tokio::fs::rename(&temporary, &destination).await {
            Ok(()) => Ok(manifest),
            Err(error) => {
                // A failed rename is still a failed creation: the
                // temporary must not survive it.
                let _ = tokio::fs::remove_dir_all(&temporary).await;
                Err(io_error(&temporary, &error))
            }
        },
        Err(error) => {
            let _ = tokio::fs::remove_dir_all(&temporary).await;
            Err(error)
        }
    }
}

/// Create a database-only backup in the existing pre-migration zip
/// format: the database plus any `-wal`/`-shm` siblings, streamed
/// into one archive under the backups directory via a sibling
/// temporary renamed into place only when complete, so an
/// interrupted creation never appears under its final name. The
/// directory is ensured with typed errors; naming stays the
/// caller's.
pub async fn create_database_backup(
    backups_dir: &Path,
    database_path: &Path,
    backup_name: &str,
) -> Result<PathBuf, BackupError> {
    ensure_directory(backups_dir)?;
    let target = backups_dir.join(backup_name);
    let temporary = backups_dir.join(format!(".tmp-{backup_name}"));
    let _ = tokio::fs::remove_file(&temporary).await;
    let written = crate::zip::related_files(database_path, &["db-wal", "db-shm"], &temporary)
        .await
        .map_err(|error| BackupError::Io {
            path: target.clone(),
            error: error.to_string(),
        });
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(error);
    }
    match tokio::fs::rename(&temporary, &target).await {
        Ok(()) => Ok(target),
        Err(error) => {
            let _ = tokio::fs::remove_file(&temporary).await;
            Err(io_error(&target, &error))
        }
    }
}

/// Remove incomplete temporaries left by interrupted backup
/// creation, matched to this app's own shapes only (the backups
/// directory is user-configurable and may be shared):
/// `.tmp-db-*-pre-migration.zst.zip` files in the root and
/// `.tmp-paired-*` directories under `paired/`. Best-effort per
/// entry; returns the removed count.
pub(crate) async fn sweep_backup_temporaries(backups_dir: &Path) -> usize {
    async fn sweep_dir(dir: &Path, is_own_temp: fn(&str) -> bool) -> usize {
        let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
            return 0;
        };
        let mut removed = 0;
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if !is_own_temp(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let result = if path.is_dir() {
                tokio::fs::remove_dir_all(&path).await
            } else {
                tokio::fs::remove_file(&path).await
            };
            if result.is_ok() {
                removed += 1;
            }
        }
        removed
    }
    sweep_dir(backups_dir, |name| {
        name.starts_with(".tmp-db-") && name.ends_with("-pre-migration.zst.zip")
    })
    .await
        + sweep_dir(&paired_dir(backups_dir), |name| {
            name.starts_with(".tmp-paired-")
        })
        .await
}

/// Minimal manifest probe: the schema version is read before the
/// full manifest so a backup in any other schema (newer, or an
/// older format whose shape changed) still reports as
/// unrestorable instead of corrupt/hidden.
#[derive(Deserialize)]
struct ManifestSchemaProbe {
    schema_version: u32,
}

async fn read_manifest(backup_dir: &Path) -> Result<PairedBackupManifest, BackupError> {
    let manifest_path = backup_dir.join(MANIFEST_FILE_NAME);
    if !manifest_path.is_file() {
        return Err(BackupError::ManifestMissing(backup_dir.to_path_buf()));
    }
    let text = tokio::fs::read_to_string(&manifest_path)
        .await
        .map_err(|error| io_error(&manifest_path, &error))?;
    let corrupt = |error: serde_json::Error| BackupError::ManifestCorrupt {
        dir: backup_dir.to_path_buf(),
        error: error.to_string(),
    };
    let probe: ManifestSchemaProbe = serde_json::from_str(&text).map_err(corrupt)?;
    if probe.schema_version != PAIRED_BACKUP_SCHEMA_VERSION {
        return Err(BackupError::UnrestorableSchema {
            found: probe.schema_version,
            supported: PAIRED_BACKUP_SCHEMA_VERSION,
        });
    }
    serde_json::from_str(&text).map_err(corrupt)
}

/// Read one backup's manifest without verifying artifact hashes:
/// the drift pre-checks that must run before anything stops.
pub(crate) async fn read_paired_manifest(
    backup_dir: &Path,
) -> Result<PairedBackupManifest, BackupError> {
    read_manifest(backup_dir).await
}

/// The directory holding one paired backup id under a backups
/// directory, whether or not it exists.
pub(crate) fn paired_backup_dir(backups_dir: &Path, backup_id: &str) -> PathBuf {
    paired_dir(backups_dir).join(backup_id)
}

/// List paired backups under a backups directory, newest first.
///
/// Incomplete temporaries and directories without a readable
/// manifest are invisible. Unsupported-schema backups list with
/// `restorable: false`. A missing `paired/` directory lists empty.
pub fn list_paired_backups(backups_dir: &Path) -> Result<Vec<BackupListing>, BackupError> {
    let mut listings = Vec::new();
    for entry in list_all_paired_entries(backups_dir)? {
        match entry.status {
            PairedEntryStatus::Corrupt { .. } => {}
            PairedEntryStatus::Restorable(manifest) => {
                let manifest = *manifest;
                listings.push(BackupListing {
                    restorable: true,
                    backup_id: manifest.backup_id,
                    dir: entry.dir,
                    created_at: manifest.created_at,
                    from_version: manifest.from_version,
                    to_version: manifest.to_version,
                    schema_version: manifest.schema_version,
                })
            }
            PairedEntryStatus::UnsupportedSchema { found } => listings.push(BackupListing {
                restorable: false,
                backup_id: entry.listing_backup_id,
                dir: entry.dir,
                created_at: entry.created_at.unwrap_or_default(),
                from_version: entry.from_version,
                to_version: entry.to_version,
                schema_version: found,
            }),
        }
    }
    listings.sort_by(|left, right| right.backup_id.cmp(&left.backup_id));
    Ok(listings)
}
