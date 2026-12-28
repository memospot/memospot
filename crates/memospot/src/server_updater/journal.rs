//! Durable install journal and active-install record.
//!
//! One owner of the `server-updater/` layout under the Memospot
//! data directory: staging, the active override tree, the install
//! journal, and `active.json`. Journal writes are temp+rename in
//! the same directory; a phase advance that the commit funnel
//! requires must succeed before the mutation it guards, so a
//! startup classification can trust the phase on disk.

#[cfg(test)]
mod tests;

use crate::paired_backup::BinarySource;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use ts_rs::TS;

/// Schema 2 added `target_binary_path`. The server updater is
/// unreleased, so no compatibility shim earns its keep: a
/// schema-1 journal from a dogfood build parses as corrupt and
/// recovery falls back to the latest paired backup.
pub(crate) const JOURNAL_SCHEMA_VERSION: u32 = 2;
const JOURNAL_FILE_NAME: &str = "journal.json";
const ACTIVE_RECORD_FILE_NAME: &str = "active.json";
const ROOT_DIR_NAME: &str = "server-updater";
const STAGING_DIR_NAME: &str = "staging";
const ACTIVE_DIR_NAME: &str = "active";
const DIST_DIR_NAME: &str = "dist";

/// Every path the updater owns under one Memospot data directory.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) struct UpdaterPaths {
    pub root: PathBuf,
    pub staging_dir: PathBuf,
    pub active_dir: PathBuf,
    pub active_binary: PathBuf,
    pub active_dist: PathBuf,
    pub journal_file: PathBuf,
    pub active_record_file: PathBuf,
}

/// Derive the updater layout for a Memospot data directory.
pub(crate) fn updater_paths(memospot_data: &Path) -> UpdaterPaths {
    let root = memospot_data.join(ROOT_DIR_NAME);
    let active_dir = root.join(ACTIVE_DIR_NAME);
    UpdaterPaths {
        staging_dir: root.join(STAGING_DIR_NAME),
        active_binary: active_dir.join(binary_file_name()),
        active_dist: active_dir.join(DIST_DIR_NAME),
        journal_file: root.join(JOURNAL_FILE_NAME),
        active_record_file: active_dir.join(ACTIVE_RECORD_FILE_NAME),
        active_dir,
        root,
    }
}

/// The override binary file name on this platform.
pub(crate) fn binary_file_name() -> &'static str {
    if cfg!(windows) { "memos.exe" } else { "memos" }
}

/// Whether an override binary path is one of the two candidate
/// binary names.
pub(crate) fn is_binary_candidate_name(file_name: &str) -> bool {
    file_name.eq_ignore_ascii_case("memos") || file_name.eq_ignore_ascii_case("memos.exe")
}

/// Commit phase recorded in the journal. `BackedUp` is written
/// after the paired backup and before any swap mutation;
/// `Swapped` is the durable pre-swap marker (a required write, so
/// its presence means a swap may have begun); `RollingBack`
/// guards every restore mutation.
#[derive(TS, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JournalPhase {
    BackedUp,
    Swapped,
    RollingBack,
}

/// How an active override was installed, as recorded in
/// `active.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum ActiveOrigin {
    Install,
    PairedRollback,
    /// A bundled adopt removed the override tree; recorded on
    /// the adopt journal for diagnostics (recovery restores the
    /// paired backup regardless of origin). Rollback rewrites
    /// the origin to `PairedRollback` when it restores the
    /// previous pair into the override tree.
    Adopt,
}

/// The install journal (`journal.json`): everything crash
/// recovery needs to prove ownership, drift-check, and restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Journal {
    pub schema_version: u32,
    pub phase: JournalPhase,
    pub backup_id: String,
    /// The safety paired backup taken before a manager restore
    /// committed to `backup_id`: crash recovery falls back to
    /// it when the target pair is unusable. Absent in journals
    /// written before manager restores existed.
    #[serde(default)]
    pub safety_backup_id: Option<String>,
    pub backups_dir: PathBuf,
    pub database_file: PathBuf,
    pub override_binary: PathBuf,
    pub override_dist: PathBuf,
    /// The binary the operation spawns after the mutation. For an
    /// install this is the override binary itself; for a bundled
    /// adopt it is the resolved bundled binary outside `active/`.
    /// Crash recovery scans this path alongside `override_binary`
    /// when proving the target server stopped, so a surviving
    /// adopted server is never invisible to the proof.
    pub target_binary_path: PathBuf,
    pub target_tag: String,
    pub target_binary_sha256: String,
    pub backup_binary_sha256: String,
    /// Bound server port, rewritten before every spawn so a
    /// recovery ping targets the port the crashed run bound.
    pub port: u16,
    pub source_repo: String,
    pub asset_name: String,
    pub binary_source: BinarySource,
    pub origin: ActiveOrigin,
    pub from_version: Option<String>,
}

/// The active install record (`active.json`): what the override
/// tree currently is, independent of any in-flight journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ActiveRecord {
    pub tag: String,
    pub source_repo: String,
    pub asset_name: String,
    pub binary_sha256: String,
    pub installed_at: String,
    pub origin: ActiveOrigin,
}

/// Read state of the journal file. The corrupt payload is
/// carried for diagnostics and matched opaquely by callers.
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum JournalRead {
    Missing,
    Present(Box<Journal>),
    Corrupt { path: PathBuf, error: String },
}

/// Journal persistence failures.
#[derive(Debug)]
pub(crate) enum JournalError {
    Io { path: PathBuf, error: String },
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, error } => {
                write!(f, "journal operation failed at {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for JournalError {}

fn io_error(path: &Path, error: &std::io::Error) -> JournalError {
    JournalError::Io {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

async fn write_json_atomic<T: Serialize>(dest: &Path, value: &T) -> Result<(), JournalError> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_error(parent, &error))?;
    }
    let stamp = uuid::Uuid::new_v4().simple().to_string();
    let temporary = dest.with_extension(format!("tmp-{stamp}"));
    let text = serde_json::to_string_pretty(value).map_err(|error| JournalError::Io {
        path: dest.to_path_buf(),
        error: error.to_string(),
    })?;
    let write = tokio::fs::write(&temporary, text).await;
    if let Err(error) = write {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(io_error(&temporary, &error));
    }
    if let Err(error) = tokio::fs::rename(&temporary, dest).await {
        let _ = tokio::fs::remove_file(&temporary).await;
        return Err(io_error(dest, &error));
    }
    Ok(())
}

/// Write the journal (temp+rename). Callers requiring a durable
/// pre-mutation marker must propagate this error and abort.
pub(crate) async fn write_journal(
    paths: &UpdaterPaths,
    journal: &Journal,
) -> Result<(), JournalError> {
    write_json_atomic(&paths.journal_file, journal).await
}

fn parse_journal(text: &str, path: &Path) -> JournalRead {
    match serde_json::from_str::<Journal>(text) {
        Ok(journal) if journal.schema_version != JOURNAL_SCHEMA_VERSION => {
            JournalRead::Corrupt {
                path: path.to_path_buf(),
                error: format!("unsupported journal schema {}", journal.schema_version),
            }
        }
        Ok(journal) => JournalRead::Present(Box::new(journal)),
        Err(error) => JournalRead::Corrupt {
            path: path.to_path_buf(),
            error: error.to_string(),
        },
    }
}

/// Read the journal without mutating anything.
pub(crate) async fn read_journal(paths: &UpdaterPaths) -> JournalRead {
    if !paths.journal_file.is_file() {
        return JournalRead::Missing;
    }
    match tokio::fs::read_to_string(&paths.journal_file).await {
        Ok(text) => parse_journal(&text, &paths.journal_file),
        Err(error) => JournalRead::Corrupt {
            path: paths.journal_file.clone(),
            error: error.to_string(),
        },
    }
}

/// Delete the journal. Absence is success.
pub(crate) async fn delete_journal(paths: &UpdaterPaths) -> Result<(), JournalError> {
    match tokio::fs::remove_file(&paths.journal_file).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(&paths.journal_file, &error)),
    }
}

/// Write the active-install record (temp+rename).
pub(crate) async fn write_active_record(
    paths: &UpdaterPaths,
    record: &ActiveRecord,
) -> Result<(), JournalError> {
    write_json_atomic(&paths.active_record_file, record).await
}

/// Read the active-install record, if one parses.
pub(crate) async fn read_active_record(paths: &UpdaterPaths) -> Option<ActiveRecord> {
    let text = tokio::fs::read_to_string(&paths.active_record_file)
        .await
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether startup may auto-clear this journal without a restore:
/// only the pre-spawn `backed_up` phase whose override file is
/// absent or still hashes to the backup binary. Every mutation
/// path advances the phase with a required write first, so
/// `backed_up` on disk proves no swap or restore began.
///
/// `override_hash` is the current override binary hash, or
/// `None` when the file is absent.
pub(crate) fn auto_clear_eligible(journal: &Journal, override_hash: Option<&str>) -> bool {
    journal.phase == JournalPhase::BackedUp
        && match override_hash {
            None => true,
            Some(hash) => hash.eq_ignore_ascii_case(&journal.backup_binary_sha256),
        }
}

/// Synchronous journal read for startup classification, which
/// runs inside the synchronous startup plan.
pub(crate) fn read_journal_sync(paths: &UpdaterPaths) -> JournalRead {
    if !paths.journal_file.is_file() {
        return JournalRead::Missing;
    }
    match std::fs::read_to_string(&paths.journal_file) {
        Ok(text) => parse_journal(&text, &paths.journal_file),
        Err(error) => JournalRead::Corrupt {
            path: paths.journal_file.clone(),
            error: error.to_string(),
        },
    }
}

/// Synchronous SHA-256 of a server binary file: `Ok(None)` when
/// the file is absent. Startup classification hashes the
/// override binary with it; adopt preflight hashes the bundled
/// candidate.
pub(crate) fn hash_binary_sync(path: &Path) -> Result<Option<String>, JournalError> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, &error)),
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| io_error(path, &error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(Some(hex))
}

/// Startup's read-only journal classification. Auto-clear
/// deletion and the staging sweep are deferred to after
/// single-instance arbitration (see `lib.rs` setup); this only
/// decides.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StartupJournalOutcome {
    None,
    AutoClear(Box<Journal>),
    RecoveryRequired,
}

/// Classify the journal for startup. An unreadable override
/// hash fails toward recovery-required, never auto-clear.
pub(crate) fn startup_outcome(paths: &UpdaterPaths) -> StartupJournalOutcome {
    match read_journal_sync(paths) {
        JournalRead::Missing => StartupJournalOutcome::None,
        JournalRead::Corrupt { .. } => StartupJournalOutcome::RecoveryRequired,
        JournalRead::Present(journal) => match hash_binary_sync(&paths.active_binary) {
            Ok(override_hash) if auto_clear_eligible(&journal, override_hash.as_deref()) => {
                StartupJournalOutcome::AutoClear(journal)
            }
            _ => StartupJournalOutcome::RecoveryRequired,
        },
    }
}

/// Remove every staging subdirectory. Best-effort per entry:
/// returns the removed count; failures are the caller's to log.
pub(crate) async fn sweep_staging(paths: &UpdaterPaths) -> usize {
    let Ok(mut entries) = tokio::fs::read_dir(&paths.staging_dir).await else {
        return 0;
    };
    let mut removed = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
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

/// Directory-name prefix of the aside copy an adopt removal
/// renames `active/` to before deleting it (see
/// `commit::swap::remove_override_tree`). The startup sweep
/// matches on the same constant so the two can never drift.
pub(crate) const ADOPT_ASIDE_PREFIX: &str = ".active.old-";

/// Remove every stranded adopt aside tree (`.active.old-<uuid>`).
/// The adopt removal renames `active/` aside and deletes the
/// copy best-effort; a delete that fails (locked files) would
/// otherwise waste disk forever under the updater root. Only
/// ever called after single-instance arbitration, when no other
/// instance can hold an in-flight removal.
pub(crate) async fn sweep_adopt_asides(paths: &UpdaterPaths) -> usize {
    let Ok(mut entries) = tokio::fs::read_dir(&paths.root).await else {
        return 0;
    };
    let mut removed = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(ADOPT_ASIDE_PREFIX)
            && tokio::fs::remove_dir_all(entry.path()).await.is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// The `rolling_back` journal binding one paired backup for a
/// restore: shared by the latest-backup retry, manual rollback,
/// and manager restores so every caller records the identical
/// durable marker. `safety_backup_id` stays `None` here;
/// manager restores set it on the returned journal.
pub(crate) fn rolling_back_journal(
    manifest: &crate::paired_backup::PairedBackupManifest,
    backups_dir: &Path,
    paths: &UpdaterPaths,
    port: u16,
    from_version: Option<String>,
    target_binary_path: PathBuf,
) -> Journal {
    Journal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        phase: JournalPhase::RollingBack,
        backup_id: manifest.backup_id.clone(),
        safety_backup_id: None,
        backups_dir: backups_dir.to_path_buf(),
        database_file: manifest.source_db_path.clone(),
        override_binary: paths.active_binary.clone(),
        override_dist: paths.active_dist.clone(),
        target_binary_path,
        target_tag: manifest.from_version.clone().unwrap_or_default(),
        target_binary_sha256: manifest.binary.sha256.clone(),
        backup_binary_sha256: manifest.binary.sha256.clone(),
        port,
        source_repo: manifest.binary_source.repo.clone().unwrap_or_default(),
        asset_name: manifest.binary_source.asset.clone().unwrap_or_default(),
        binary_source: manifest.binary_source.clone(),
        origin: ActiveOrigin::PairedRollback,
        from_version,
    }
}
