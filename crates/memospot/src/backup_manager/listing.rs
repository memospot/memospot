//! Unified backup listing for the manager screen: paired
//! backups (including corrupt and unsupported-schema entries) and
//! pre-migration database archives from one resolved backups
//! directory, newest first. Listing reads metadata only —
//! manifests, directory entries, archive entry names — never
//! artifact hashes.

use super::dto::{BackupEntry, BackupKind};
use crate::paired_backup::{
    PAIRED_BACKUP_SCHEMA_VERSION, PairedBackupManifest, PairedEntryStatus,
    database_archive_set, list_all_paired_entries,
};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// One listed backup with the resolved path and, for
/// restorable paired entries, the manifest. UI-supplied ids
/// resolve through this listing only, never into paths raw.
#[derive(Clone, Debug)]
pub(crate) struct ListedBackup {
    pub entry: BackupEntry,
    pub path: PathBuf,
    pub manifest: Option<PairedBackupManifest>,
    /// Sort key: embedded creation time in epoch seconds.
    sort_key: i64,
}

const PRE_MIGRATION_PREFIX: &str = "db-";
const PRE_MIGRATION_SUFFIX: &str = "-pre-migration.zst.zip";

fn is_pre_migration_name(name: &str) -> bool {
    name.starts_with(PRE_MIGRATION_PREFIX) && name.ends_with(PRE_MIGRATION_SUFFIX)
}

/// Parse `YYYYMMDDHHMMSS` digit groups into epoch seconds in
/// the system zone. Returns `None` for anything malformed.
fn local_stamp_epoch(digits_date: &str, digits_time: &str) -> Option<i64> {
    let parse = |text: &str, len: usize| -> Option<i64> {
        if text.len() == len && text.bytes().all(|byte| byte.is_ascii_digit()) {
            text.parse().ok()
        } else {
            None
        }
    };
    let year = parse(digits_date.get(0..4)?, 4)?;
    let month = parse(digits_date.get(4..6)?, 2)?;
    let day = parse(digits_date.get(6..8)?, 2)?;
    let hour = parse(digits_time.get(0..2)?, 2)?;
    let minute = parse(digits_time.get(2..4)?, 2)?;
    let second = parse(digits_time.get(4..6)?, 2)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let civil = jiff::civil::DateTime::new(
        year as i16,
        month as i8,
        day as i8,
        hour as i8,
        minute as i8,
        second as i8,
        0,
    )
    .ok()?;
    let zoned = civil.to_zoned_datetime(jiff::tz::TimeZone::system()).ok()?;
    Some(zoned.timestamp().as_second())
}

fn paired_stamp_epoch(dir_name: &str) -> Option<i64> {
    // `paired-YYYYMMDDHHMMSS-<from>-<to>-<rand>`
    let rest = dir_name.strip_prefix("paired-")?;
    let stamp = rest.get(0..14)?;
    local_stamp_epoch(stamp.get(0..8)?, stamp.get(8..14)?)
}

fn paired_stamp_label(dir_name: &str) -> String {
    let Some(rest) = dir_name.strip_prefix("paired-") else {
        return String::new();
    };
    let Some(stamp) = rest.get(0..14) else {
        return String::new();
    };
    let (date, time) = (stamp.get(0..8), stamp.get(8..14));
    match (date, time) {
        (Some(date), Some(time))
            if date.bytes().all(|b| b.is_ascii_digit())
                && time.bytes().all(|b| b.is_ascii_digit()) =>
        {
            format!(
                "{}-{}-{} {}:{}:{}",
                &date[0..4],
                &date[4..6],
                &date[6..8],
                &time[0..2],
                &time[2..4],
                &time[4..6]
            )
        }
        _ => String::new(),
    }
}

fn pre_migration_stamp_epoch(file_name: &str) -> Option<i64> {
    // `db-YYYYMMDD-HHMMSS-pre-migration.zst.zip`
    let rest = file_name.strip_prefix(PRE_MIGRATION_PREFIX)?;
    let date = rest.get(0..8)?;
    if rest.get(8..9)? != "-" {
        return None;
    }
    let time = rest.get(9..15)?;
    local_stamp_epoch(date, time)
}

fn pre_migration_label(file_name: &str) -> String {
    let Some(rest) = file_name.strip_prefix(PRE_MIGRATION_PREFIX) else {
        return String::new();
    };
    let (date, time) = (rest.get(0..8), rest.get(9..15));
    match (date, time) {
        (Some(date), Some(time))
            if date.bytes().all(|b| b.is_ascii_digit())
                && time.bytes().all(|b| b.is_ascii_digit()) =>
        {
            format!(
                "{}-{}-{} {}:{}:{}",
                &date[0..4],
                &date[4..6],
                &date[6..8],
                &time[0..2],
                &time[2..4],
                &time[4..6]
            )
        }
        _ => String::new(),
    }
}

fn mtime_epoch(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(i64::MIN)
}

/// Render a manifest UTC timestamp in the system zone so it
/// labels consistently beside the local filename stamps.
fn local_timestamp_label(created_at: &str) -> String {
    created_at
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|timestamp| timestamp.to_zoned_datetime(jiff::tz::TimeZone::system()))
        .map(|zoned| zoned.strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| created_at.to_string())
}

fn manifest_epoch(created_at: Option<&str>) -> Option<i64> {
    let text = created_at?;
    let timestamp: jiff::Timestamp = text.parse().ok()?;
    Some(timestamp.as_second())
}

/// Enumerate the unified list. `journal_ids` names the paired
/// backups the install journal currently references so their
/// entries flag `journal_referenced`. A missing backups
/// directory enumerates empty; other IO failures return with
/// the path that failed instead of silently listing nothing.
pub(crate) async fn list_backups_unified(
    backups_dir: &Path,
    journal_ids: &[(String, Option<String>)],
) -> Result<Vec<ListedBackup>, String> {
    let mut listed: Vec<ListedBackup> = Vec::new();
    let referenced = |id: &str| {
        journal_ids
            .iter()
            .any(|(backup_id, safety)| backup_id == id || safety.as_deref() == Some(id))
    };

    // Enumeration is synchronous metadata IO (directory reads
    // and manifest reads); keep it off the async runtime worker.
    let backups_dir_ = backups_dir.to_path_buf();
    let entries = tokio::task::spawn_blocking(move || list_all_paired_entries(&backups_dir_))
        .await
        .map_err(|error| format!("could not list paired backups: {error}"))?
        .map_err(|error| error.to_string())?;
    {
        for entry in entries {
            let (kind, restorable, reason, manifest) = match &entry.status {
                PairedEntryStatus::Restorable(manifest) => {
                    (BackupKind::Paired, true, None, Some((**manifest).clone()))
                }
                PairedEntryStatus::UnsupportedSchema { found } => {
                    let reason = if *found > PAIRED_BACKUP_SCHEMA_VERSION {
                        format!("created by a newer backup format (schema version {found})")
                    } else {
                        format!("unsupported backup format (schema version {found})")
                    };
                    (BackupKind::Paired, false, Some(reason), None)
                }
                PairedEntryStatus::Corrupt { reason } => {
                    (BackupKind::Corrupt, false, Some(reason.clone()), None)
                }
            };
            let sort_key = manifest_epoch(entry.created_at.as_deref())
                .or_else(|| paired_stamp_epoch(&entry.dir_name))
                .unwrap_or_else(|| mtime_epoch(&entry.dir));
            // Directory size for corrupt/unsupported entries is
            // a blocking recursive walk; keep it off the async
            // runtime worker.
            let total_size = match entry.total_size {
                Some(size) => Some(size),
                None => {
                    let dir_ = entry.dir.clone();
                    tokio::task::spawn_blocking(move || dir_total_size(&dir_))
                        .await
                        .ok()
                        .map(Some)
                        .unwrap_or(None)
                }
            };
            listed.push(ListedBackup {
                entry: BackupEntry {
                    id: entry.dir_name.clone(),
                    kind,
                    created_label: entry
                        .created_at
                        .clone()
                        .map(|created_at| local_timestamp_label(&created_at))
                        .unwrap_or_else(|| paired_stamp_label(&entry.dir_name)),
                    from_version: entry.from_version.clone(),
                    to_version: entry.to_version.clone(),
                    mode: entry.mode.clone(),
                    total_size,
                    binary_present: entry.binary_present,
                    database_present: entry.database_present,
                    dist_present: entry.dist_present,
                    restorable,
                    unrestorable_reason: reason,
                    database_file_name: None,
                    journal_referenced: referenced(&entry.dir_name),
                },
                path: entry.dir.clone(),
                manifest,
                sort_key,
            });
        }
    }

    let read_dir = match tokio::fs::read_dir(backups_dir).await {
        Ok(read_dir) => Some(read_dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "could not list backups in {}: {error}",
                backups_dir.display()
            ));
        }
    };
    if let Some(mut remaining) = read_dir {
        let mut zip_paths: Vec<PathBuf> = Vec::new();
        while let Some(entry) = remaining.next_entry().await.map_err(|error| {
            format!(
                "could not list backups in {}: {error}",
                backups_dir.display()
            )
        })? {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_file() && is_pre_migration_name(&name) {
                zip_paths.push(path);
            }
        }
        for path in zip_paths {
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let sort_key =
                pre_migration_stamp_epoch(&file_name).unwrap_or_else(|| mtime_epoch(&path));
            let (restorable, reason, database_file_name) =
                match database_archive_set(&path).await {
                    Ok(set) => (true, None, Some(set.db_file_name)),
                    Err(error) => (false, Some(error.to_string()), None),
                };
            listed.push(ListedBackup {
                entry: BackupEntry {
                    id: file_name.clone(),
                    kind: BackupKind::PreMigration,
                    created_label: pre_migration_label(&file_name),
                    from_version: None,
                    to_version: None,
                    mode: None,
                    total_size: Some(file_size(&path)),
                    binary_present: false,
                    database_present: None,
                    dist_present: None,
                    restorable,
                    unrestorable_reason: reason,
                    database_file_name,
                    journal_referenced: referenced(&file_name),
                },
                path,
                manifest: None,
                sort_key,
            });
        }
    }

    listed.sort_by(|left, right| {
        right
            .sort_key
            .cmp(&left.sort_key)
            .then_with(|| right.entry.id.cmp(&left.entry.id))
    });
    Ok(listed)
}

/// Total size of every file under a directory (metadata
/// only), derived for corrupt/unsupported entries whose
/// manifest records no sizes. Computed only here, never on
/// the updater's listing path.
fn dir_total_size(dir: &Path) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            // symlink_metadata never follows links: a symlinked
            // directory (possibly a cycle in a shared backups
            // directory) is neither recursed into nor counted.
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_dir() {
                walk(&entry.path(), total);
            } else if metadata.is_file() {
                *total += metadata.len();
            }
        }
    }
    let mut total = 0;
    walk(dir, &mut total);
    total
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

/// Reject any id that is not exactly one plain file name.
pub(crate) fn is_plain_backup_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && Path::new(id)
            .file_name()
            .map(|name| name == id)
            .unwrap_or(false)
}

/// Resolve a UI-supplied id against a fresh unified listing.
/// The returned path always comes from the enumeration, never
/// from joining the id onto the backups directory.
pub(crate) fn resolve_listed<'a>(
    listed: &'a [ListedBackup],
    id: &str,
) -> Option<&'a ListedBackup> {
    if !is_plain_backup_id(id) {
        return None;
    }
    listed.iter().find(|entry| entry.entry.id == id)
}
