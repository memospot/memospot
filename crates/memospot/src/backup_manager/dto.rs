//! Data-transfer types for the backup-manager commands,
//! shared by command results and the state snapshot event.

use super::session::BackupManagerSessionState;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Why mutating backup operations are disabled right now.
/// Listing and verification stay available under every reason.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupManagerDisabledReason {
    RemoteTarget,
    RecoveryRequired,
    NotManagedTarget,
}

/// What kind of backup one unified-list entry is.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupKind {
    /// A paired backup (binary + database + dist tree).
    Paired,
    /// A database-only pre-migration archive.
    PreMigration,
    /// A paired-backup directory whose manifest cannot be read.
    Corrupt,
}

/// One row of the unified backup list. The id is canonical:
/// the paired directory name or the pre-migration file name.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub id: String,
    pub kind: BackupKind,
    /// Display timestamp: the manifest creation time for paired
    /// backups, the filename stamp for pre-migration archives.
    pub created_label: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub mode: Option<String>,
    /// Sum of recorded stored artifact sizes (compressed for
    /// paired backups), or the total directory size when no
    /// supported manifest is available.
    pub total_size: Option<u64>,
    pub binary_present: bool,
    pub database_present: Option<bool>,
    pub dist_present: Option<bool>,
    pub restorable: bool,
    pub unrestorable_reason: Option<String>,
    /// Pre-migration archives only: the single database entry
    /// name inside the zip.
    pub database_file_name: Option<String>,
    /// The install journal currently references this backup
    /// (as its restore target or its safety pair), so it
    /// cannot be deleted.
    pub journal_referenced: bool,
}

/// Everything the backup-manager screen renders besides the
/// list itself, on mount/focus.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManagerState {
    pub disabled_reason: Option<BackupManagerDisabledReason>,
    pub recovery_required: bool,
    pub demo_mode: bool,
    pub current_version: Option<String>,
    /// File name of the database the running server uses, for
    /// the database-only mode-mismatch warning.
    pub current_database_file: Option<String>,
    pub active_operation: Option<BackupManagerSessionState>,
}
