//! Database-only pre-migration backups: the delivered
//! zstd-zip format (`db-<stamp>-pre-migration.zst.zip` holding
//! one database file plus its `-wal`/`-shm` siblings). Reading
//! validates the entry set under the same guards as staged
//! server archives, integrity-checks the extracted database on
//! a disposable copy, and installs the database set with the
//! staged/aside discipline paired restore uses. The extracted
//! `-shm` sibling is never installed.

use super::restore::{
    StagedSidecar, abort_restore, copy_aside, remove_file_required, remove_path_best_effort,
    replace_file, restore_staged_sidecars, stage_copy, stage_sidecar,
};
use super::{BackupError, StoppedProof, StoppedProofKind, io_error};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// The validated entry set of one pre-migration archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DatabaseArchiveSet {
    pub db_file_name: String,
    pub stem: String,
    pub has_wal: bool,
    pub has_shm: bool,
}

/// A pre-migration archive extracted into a caller-owned
/// staging directory. The caller removes the staging directory.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedDatabase {
    pub staging_dir: PathBuf,
    pub db_path: PathBuf,
    pub wal_path: Option<PathBuf>,
    pub db_file_name: String,
}

struct EntryMeta {
    name: String,
    uncompressed_size: u64,
    is_dir: bool,
    is_link: bool,
}

/// Extracted-size cap for database archives. Zstd-compressed
/// SQLite pages compress far better than server assets, so the
/// asset cap would falsely reject valid large databases; this
/// bound stays generous while still stopping zip bombs, and
/// streamed bytes are enforced against it separately.
fn database_extraction_cap(zip_size: u64) -> u64 {
    zip_size.saturating_mul(16).saturating_add(64 * 1024 * 1024)
}

fn archive_error(zip_path: &Path, error: impl std::fmt::Display) -> BackupError {
    BackupError::Io {
        path: zip_path.to_path_buf(),
        error: format!("malformed backup archive: {error}"),
    }
}

async fn read_entries(zip_path: &Path) -> Result<Vec<EntryMeta>, BackupError> {
    use async_zip::tokio::read::seek::ZipFileReader;

    let file = tokio::fs::File::open(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    let reader = ZipFileReader::with_tokio(tokio::io::BufReader::new(file))
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut entries = Vec::new();
    for stored in reader.file().entries() {
        let entry = stored;
        let name = entry
            .filename()
            .as_str()
            .map_err(|error| archive_error(zip_path, error))?
            .to_string();
        let is_link = entry
            .unix_permissions()
            .map(|mode| mode & 0o170000 == 0o120000)
            .unwrap_or(false);
        entries.push(EntryMeta {
            name,
            uncompressed_size: entry.uncompressed_size(),
            is_dir: entry.dir().unwrap_or(false),
            is_link,
        });
    }
    Ok(entries)
}

fn is_plain_file_name(name: &str) -> bool {
    let candidate = Path::new(name);
    let mut components = candidate.components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Validate the entry set: exactly one `<stem>.db` plus the
/// optional same-stem `.db-wal` / `.db-shm` siblings the
/// pre-migration writer produces, nothing else.
fn validate_entry_set(
    zip_path: &Path,
    entries: &[EntryMeta],
) -> Result<DatabaseArchiveSet, BackupError> {
    let reject = |detail: String| BackupError::Io {
        path: zip_path.to_path_buf(),
        error: detail,
    };
    let mut seen: HashSet<&str> = HashSet::new();
    for entry in entries {
        if entry.is_dir || entry.is_link || !is_plain_file_name(&entry.name) {
            return Err(reject(format!(
                "backup archive entry is not a plain file: {}",
                entry.name
            )));
        }
        if !seen.insert(entry.name.as_str()) {
            return Err(reject(format!(
                "backup archive entry is duplicated: {}",
                entry.name
            )));
        }
    }
    let databases: Vec<&EntryMeta> = entries
        .iter()
        .filter(|entry| entry.name.ends_with(".db"))
        .collect();
    if databases.len() != 1 {
        return Err(reject(format!(
            "backup archive must hold exactly one database file, found {}",
            databases.len()
        )));
    }
    let db_file_name = databases[0].name.clone();
    let stem = db_file_name
        .strip_suffix(".db")
        .filter(|stem| !stem.is_empty())
        .ok_or_else(|| reject(format!("invalid database file name: {db_file_name}")))?
        .to_string();
    let wal_name = format!("{stem}.db-wal");
    let shm_name = format!("{stem}.db-shm");
    for entry in entries {
        if entry.name != db_file_name && entry.name != wal_name && entry.name != shm_name {
            return Err(reject(format!(
                "backup archive entry does not belong to {db_file_name}: {}",
                entry.name
            )));
        }
    }
    Ok(DatabaseArchiveSet {
        has_wal: seen.contains(wal_name.as_str()),
        has_shm: seen.contains(shm_name.as_str()),
        db_file_name,
        stem,
    })
}

fn check_claimed_size(
    zip_path: &Path,
    entries: &[EntryMeta],
    cap: u64,
) -> Result<(), BackupError> {
    let total: u64 = entries.iter().fold(0u64, |sum, entry| {
        sum.saturating_add(entry.uncompressed_size)
    });
    if total > cap {
        return Err(BackupError::Io {
            path: zip_path.to_path_buf(),
            error: format!("extracted size exceeds the limit of {cap} bytes"),
        });
    }
    Ok(())
}

/// Read only the archive's entry metadata (no decompression):
/// the validated entry set for listing-time display.
pub(crate) async fn database_archive_set(
    zip_path: &Path,
) -> Result<DatabaseArchiveSet, BackupError> {
    let entries = read_entries(zip_path).await?;
    validate_entry_set(zip_path, &entries)
}

/// Verify a pre-migration archive: entry-set validation plus
/// a full streamed read of every entry proves the archive is
/// readable end to end. Nothing is written.
pub(crate) async fn verify_database_backup(
    zip_path: &Path,
) -> Result<DatabaseArchiveSet, BackupError> {
    use async_zip::tokio::read::seek::ZipFileReader;
    use tokio::io::AsyncReadExt;

    let entries = read_entries(zip_path).await?;
    let set = validate_entry_set(zip_path, &entries)?;
    let zip_size = tokio::fs::metadata(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?
        .len();
    let cap = database_extraction_cap(zip_size);
    check_claimed_size(zip_path, &entries, cap)?;

    let file = tokio::fs::File::open(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    let mut reader = ZipFileReader::with_tokio(tokio::io::BufReader::new(file))
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut streamed: u64 = 0;
    for index in 0..entries.len() {
        let entry_reader = reader
            .reader_without_entry(index)
            .await
            .map_err(|error| archive_error(zip_path, error))?;
        let entry_reader = tokio_util::compat::FuturesAsyncReadCompatExt::compat(entry_reader);
        let remaining = (cap + 1).saturating_sub(streamed);
        let mut limited = entry_reader.take(remaining);
        let copied = tokio::io::copy(&mut limited, &mut tokio::io::sink())
            .await
            .map_err(|error| io_error(zip_path, &error))?;
        streamed += copied;
        if streamed > cap {
            return Err(BackupError::Io {
                path: zip_path.to_path_buf(),
                error: format!("extracted size exceeds the limit of {cap} bytes"),
            });
        }
    }
    Ok(set)
}

/// Extract a validated pre-migration archive into `staging_dir`
/// (created here; the caller owns and removes it).
pub(crate) async fn extract_database_backup(
    zip_path: &Path,
    staging_dir: &Path,
) -> Result<ExtractedDatabase, BackupError> {
    use async_zip::tokio::read::seek::ZipFileReader;
    use tokio::io::AsyncReadExt;

    let entries = read_entries(zip_path).await?;
    let set = validate_entry_set(zip_path, &entries)?;
    let zip_size = tokio::fs::metadata(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?
        .len();
    let cap = database_extraction_cap(zip_size);
    check_claimed_size(zip_path, &entries, cap)?;

    tokio::fs::create_dir_all(staging_dir)
        .await
        .map_err(|error| io_error(staging_dir, &error))?;
    let file = tokio::fs::File::open(zip_path)
        .await
        .map_err(|error| io_error(zip_path, &error))?;
    let mut reader = ZipFileReader::with_tokio(tokio::io::BufReader::new(file))
        .await
        .map_err(|error| archive_error(zip_path, error))?;
    let mut streamed: u64 = 0;
    for (index, entry) in entries.iter().enumerate() {
        let dest = staging_dir.join(&entry.name);
        let entry_reader = reader
            .reader_without_entry(index)
            .await
            .map_err(|error| archive_error(zip_path, error))?;
        let entry_reader = tokio_util::compat::FuturesAsyncReadCompatExt::compat(entry_reader);
        let mut out = tokio::fs::File::create(&dest)
            .await
            .map_err(|error| io_error(&dest, &error))?;
        let remaining = (cap + 1).saturating_sub(streamed);
        let mut limited = entry_reader.take(remaining);
        let copied = tokio::io::copy(&mut limited, &mut out)
            .await
            .map_err(|error| io_error(&dest, &error))?;
        streamed += copied;
        if streamed > cap {
            return Err(BackupError::Io {
                path: zip_path.to_path_buf(),
                error: format!("extracted size exceeds the limit of {cap} bytes"),
            });
        }
    }
    let wal_path = if set.has_wal {
        Some(staging_dir.join(format!("{}.db-wal", set.stem)))
    } else {
        None
    };
    Ok(ExtractedDatabase {
        staging_dir: staging_dir.to_path_buf(),
        db_path: staging_dir.join(&set.db_file_name),
        wal_path,
        db_file_name: set.db_file_name,
    })
}

/// Integrity-check the extracted database on a disposable copy
/// (database plus its WAL sibling), so opening it read-write
/// can never rewrite the files slated for installation. A
/// zero-byte or non-SQLite main file never passes as an empty
/// database.
pub(crate) async fn check_database_integrity(
    extracted: &ExtractedDatabase,
) -> Result<(), BackupError> {
    use tokio::io::AsyncReadExt;

    let mut header = [0u8; 16];
    let mut file = tokio::fs::File::open(&extracted.db_path)
        .await
        .map_err(|error| io_error(&extracted.db_path, &error))?;
    file.read_exact(&mut header)
        .await
        .map_err(|error| io_error(&extracted.db_path, &error))?;
    if &header != b"SQLite format 3\0" {
        return Err(BackupError::Io {
            path: extracted.db_path.clone(),
            error: "database file in the backup is not a SQLite database".to_string(),
        });
    }
    let check_dir = extracted.staging_dir.join(".integrity-check");
    tokio::fs::create_dir_all(&check_dir)
        .await
        .map_err(|error| io_error(&check_dir, &error))?;
    let check_db = check_dir.join(&extracted.db_file_name);
    let result = async {
        tokio::fs::copy(&extracted.db_path, &check_db)
            .await
            .map_err(|error| io_error(&extracted.db_path, &error))?;
        if let Some(wal_path) = &extracted.wal_path {
            let wal_name = wal_path
                .file_name()
                .ok_or_else(|| io_error(wal_path, &std::io::Error::other("no file name")))?;
            tokio::fs::copy(wal_path, check_dir.join(wal_name))
                .await
                .map_err(|error| io_error(wal_path, &error))?;
        }
        crate::sqlite::integrity_check(&check_db)
            .await
            .map_err(|error| BackupError::Io {
                path: extracted.db_path.clone(),
                error: error.to_string(),
            })
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&check_dir).await;
    result
}

/// Roll a failed database install back to the copied-aside
/// main file and the staged sidecars, mirroring paired
/// restore's commit rollback: the aside copy is preserved
/// when the rollback itself fails.
async fn rollback_db_install(
    primary: BackupError,
    db_aside: &Option<PathBuf>,
    staged_sidecars: &[StagedSidecar],
    destination_db: &Path,
) -> BackupError {
    let rolled_back = match db_aside {
        Some(aside) => replace_file(aside, destination_db).await,
        None => remove_file_required(destination_db).await,
    };
    match rolled_back {
        Ok(()) => match restore_staged_sidecars(staged_sidecars).await {
            Ok(()) => {
                if let Some(aside) = db_aside {
                    remove_path_best_effort(aside).await;
                }
                primary
            }
            Err(sidecar_error) => BackupError::Io {
                path: destination_db.to_path_buf(),
                error: format!(
                    "{primary}; sidecar rollback failed: {sidecar_error}; \
                     staged sidecars preserved in *.restore-old files"
                ),
            },
        },
        Err(rollback_error) => BackupError::Io {
            path: destination_db.to_path_buf(),
            error: format!(
                "{primary}; rollback failed: {rollback_error}; \
                 pre-restore copies preserved in .restore-db.old aside file"
            ),
        },
    }
}

/// Install an extracted pre-migration database set at
/// `destination_db`.
///
/// Requires a [`StoppedProof`]. The new main file and WAL (when
/// the archive carries one) are staged as temp siblings, the
/// current main file is copied aside, and current `-wal`/`-shm`
/// sidecars are renamed aside before any commit rename, so a
/// failure before the commit leaves the destination untouched
/// and a commit failure rolls back from the aside copies. An
/// absent WAL deletes the current WAL; the extracted `-shm` is
/// never installed and any current `-shm` is deleted.
pub(crate) async fn restore_database_backup(
    extracted: &ExtractedDatabase,
    destination_db: &Path,
    proof: StoppedProof,
) -> Result<(), BackupError> {
    match proof.kind() {
        StoppedProofKind::CleanStopVerifiedCheckpoint
        | StoppedProofKind::VerifiedNotRunning
        | StoppedProofKind::RecoveryClear(_)
        | StoppedProofKind::ScanVerified(_) => {}
    }

    let wal_dest = destination_db.with_extension("db-wal");
    let shm_dest = destination_db.with_extension("db-shm");
    let mut staged_sidecars: Vec<StagedSidecar> = Vec::new();
    for sidecar_path in [&wal_dest, &shm_dest] {
        match stage_sidecar(sidecar_path).await {
            Ok(Some(staged)) => staged_sidecars.push(staged),
            Ok(None) => {}
            Err(error) => {
                return Err(abort_restore(error, &staged_sidecars, destination_db).await);
            }
        }
    }

    let db_stage = match stage_copy(&extracted.db_path, destination_db).await {
        Ok(staged) => staged,
        Err(error) => {
            return Err(abort_restore(error, &staged_sidecars, destination_db).await);
        }
    };
    let wal_stage = match &extracted.wal_path {
        Some(wal_path) => match stage_copy(wal_path, &wal_dest).await {
            Ok(staged) => Some(staged),
            Err(error) => {
                let _ = tokio::fs::remove_file(&db_stage).await;
                return Err(abort_restore(error, &staged_sidecars, destination_db).await);
            }
        },
        None => None,
    };

    let db_aside_path = destination_db.with_file_name(".restore-db.old");
    let db_aside = if destination_db.exists() {
        match copy_aside(destination_db, &db_aside_path).await {
            Ok(()) => Some(db_aside_path.clone()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&db_stage).await;
                if let Some(stage) = &wal_stage {
                    let _ = tokio::fs::remove_file(stage).await;
                }
                remove_path_best_effort(&db_aside_path).await;
                return Err(abort_restore(error, &staged_sidecars, destination_db).await);
            }
        }
    } else {
        None
    };

    if let Err(error) = tokio::fs::rename(&db_stage, destination_db).await {
        let _ = tokio::fs::remove_file(&db_stage).await;
        if let Some(stage) = &wal_stage {
            let _ = tokio::fs::remove_file(stage).await;
        }
        let primary = io_error(destination_db, &error);
        return Err(
            rollback_db_install(primary, &db_aside, &staged_sidecars, destination_db).await,
        );
    }
    if let Some(stage) = &wal_stage
        && let Err(error) = tokio::fs::rename(stage, &wal_dest).await
    {
        let _ = tokio::fs::remove_file(stage).await;
        let primary = io_error(&wal_dest, &error);
        return Err(
            rollback_db_install(primary, &db_aside, &staged_sidecars, destination_db).await,
        );
    }

    // Remove the aside unconditionally: when no aside was
    // taken this operation, a stale copy from an earlier
    // failed rollback would otherwise linger beside the
    // live database forever.
    remove_path_best_effort(&db_aside_path).await;
    // The commit succeeded: staged sidecars sit under
    // non-replayable names, so deleting them is cleanup only.
    for sidecar in &staged_sidecars {
        let _ = remove_file_required(&sidecar.staged).await;
    }
    Ok(())
}
