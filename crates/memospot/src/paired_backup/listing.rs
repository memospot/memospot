//! Directory enumeration and classification for paired
//! backups: every directory under `paired/` classified as
//! restorable, unsupported-schema, or corrupt, so the backup
//! manager can surface entries the delivered listing hides.

use super::compress;
use super::restore;
use super::{
    BackupError, DIST_ARCHIVE_NAME, MANIFEST_FILE_NAME, PAIRED_BACKUP_SCHEMA_VERSION,
    PairedBackupManifest, io_error, paired_dir,
};
use std::path::{Path, PathBuf};

/// Classification of one directory under `paired/`: restorable
/// with its manifest, an unsupported schema version, or corrupt
/// with the reason it cannot be read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PairedEntryStatus {
    Restorable(Box<PairedBackupManifest>),
    UnsupportedSchema { found: u32 },
    Corrupt { reason: String },
}

/// One directory under `paired/`, classified for the backup
/// manager's unified list. Unlike `list_paired_backups`,
/// corrupt directories surface instead of being hidden; the
/// manager layer decides presentation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PairedEntry {
    /// Canonical id: the directory name. Manifest ids are
    /// display metadata only and may differ.
    pub dir_name: String,
    pub dir: PathBuf,
    pub status: PairedEntryStatus,
    /// The id `list_paired_backups` reports for this entry
    /// (manifest id, probe id, or directory name).
    pub listing_backup_id: String,
    pub created_at: Option<String>,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub mode: Option<String>,
    /// Sum of recorded stored artifact sizes (compressed
    /// binary + database + dist archives) for restorable
    /// entries; `None` when no supported manifest is available
    /// (the manager layer derives a directory size for display
    /// instead).
    pub total_size: Option<u64>,
    pub binary_present: bool,
    pub database_present: Option<bool>,
    pub dist_present: Option<bool>,
}

/// Enumerate every paired-backup directory under a backups
/// directory, including corrupt ones. Dot-prefixed names
/// (incomplete `.tmp-` temporaries) are never entries. A
/// missing `paired/` directory enumerates empty. Order is by
/// directory name; callers sort for display.
pub(crate) fn list_all_paired_entries(
    backups_dir: &Path,
) -> Result<Vec<PairedEntry>, BackupError> {
    let paired = paired_dir(backups_dir);
    if !paired.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let raw = std::fs::read_dir(&paired).map_err(|error| io_error(&paired, &error))?;
    for entry in raw {
        let entry = entry.map_err(|error| io_error(&paired, &error))?;
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        if dir_name.starts_with('.') {
            continue;
        }
        entries.push(classify_paired_entry(dir_name, dir));
    }
    entries.sort_by(|left, right| left.dir_name.cmp(&right.dir_name));
    Ok(entries)
}

fn classify_paired_entry(dir_name: String, dir: PathBuf) -> PairedEntry {
    let corrupt = |reason: String| PairedEntry {
        listing_backup_id: dir_name.clone(),
        dir_name: dir_name.clone(),
        dir: dir.clone(),
        status: PairedEntryStatus::Corrupt { reason },
        created_at: None,
        from_version: None,
        to_version: None,
        mode: None,
        total_size: None,
        binary_present: false,
        database_present: None,
        dist_present: None,
    };
    let manifest_path = dir.join(MANIFEST_FILE_NAME);
    if !manifest_path.is_file() {
        return corrupt(BackupError::ManifestMissing(dir.clone()).to_string());
    }
    let text = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(error) => return corrupt(io_error(&manifest_path, &error).to_string()),
    };
    // Probe the schema first, leniently: an unsupported-schema
    // manifest whose shape changed (fields renamed, removed,
    // or retyped) still lists as unrestorable, degrading any
    // unavailable metadata to the directory name / empty.
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return corrupt(
                BackupError::ManifestCorrupt {
                    dir: dir.clone(),
                    error: error.to_string(),
                }
                .to_string(),
            );
        }
    };
    let probe_str = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let Some(schema_version) = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
    else {
        return corrupt(
            BackupError::ManifestCorrupt {
                dir: dir.clone(),
                error: "manifest has no schema version".to_string(),
            }
            .to_string(),
        );
    };
    if schema_version != PAIRED_BACKUP_SCHEMA_VERSION {
        return PairedEntry {
            listing_backup_id: probe_str("backup_id").unwrap_or_else(|| dir_name.clone()),
            dir_name,
            dir: dir.clone(),
            status: PairedEntryStatus::UnsupportedSchema {
                found: schema_version,
            },
            created_at: probe_str("created_at"),
            from_version: probe_str("from_version"),
            to_version: probe_str("to_version"),
            mode: probe_str("mode"),
            total_size: None,
            binary_present: false,
            database_present: None,
            dist_present: None,
        };
    }
    let manifest: PairedBackupManifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(error) => {
            return corrupt(
                BackupError::ManifestCorrupt {
                    dir: dir.clone(),
                    error: error.to_string(),
                }
                .to_string(),
            );
        }
    };
    let present = |file_name: &str| {
        restore::artifact_path(&dir, &compress::stored_file_name(file_name))
            .map(|path| path.is_file())
            .unwrap_or(false)
    };
    let binary_present = present(&manifest.binary.file_name);
    let database_present = manifest
        .database
        .as_ref()
        .map(|database| present(&database.file_name));
    let dist_present = manifest
        .dist
        .as_ref()
        .map(|_| dir.join(DIST_ARCHIVE_NAME).is_file());
    let total_size = manifest
        .binary
        .stored_size
        .saturating_add(
            manifest
                .database
                .as_ref()
                .map(|database| database.stored_size)
                .unwrap_or(0),
        )
        .saturating_add(
            manifest
                .dist
                .as_ref()
                .map(|dist| dist.stored_size)
                .unwrap_or(0),
        );
    PairedEntry {
        listing_backup_id: manifest.backup_id.clone(),
        dir_name,
        dir,
        status: PairedEntryStatus::Restorable(Box::new(manifest.clone())),
        created_at: Some(manifest.created_at),
        from_version: manifest.from_version,
        to_version: manifest.to_version,
        mode: Some(manifest.mode),
        total_size: Some(total_size),
        binary_present,
        database_present,
        dist_present,
    }
}
