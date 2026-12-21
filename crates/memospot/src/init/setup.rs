/// Configuration and path setup.
///
/// Resolves the application data directory and loads the configuration
/// file. Startup resolution itself lives in `crate::startup`; database
/// migration stays here as the Managed Memos server's migration adapter.
use super::writable::check_writable;
use crate::fl;
use crate::paths::{PathError, PathResolver};
use crate::runtime_config::RuntimePaths;
use crate::sqlite;
use crate::startup::StartupError;
use crate::user_path::{BackupsDirOutcome, UserPaths};
use config::Config;
use dialog::*;
use log::{debug, info, warn};
use migration::{Migrator, MigratorTraitSelf};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::time::Instant;

/// Resolve the application data directory without ensuring it exists.
///
/// Falls back to a relative `.{app_name}` directory when resolution
/// fails. Ensuring the directory and checking writability are startup
/// resolution's job.
pub fn resolve_data_path(app_name: &str) -> PathBuf {
    match PathResolver::from_env().app_data(app_name) {
        Ok(path) => path,
        // Kept as the resolved path; startup's ensure step reports it.
        Err(PathError::NotADirectory(path)) => path,
        Err(error) => {
            warn!("failed to resolve the application data directory: {error}");
            PathBuf::from(format!(".{app_name}"))
        }
    }
}

/// A fatal pre-spawn migration failure.
///
/// Today's split, kept typed at this seam: database connect and
/// post-migration close failures and backup-directory preparation
/// failures are fatal, while a failed migration run only warns and
/// spawning continues. The cold-start caller maps a fatal error back
/// to the historical panic dialog via
/// [`FatalMigrationError::panic_dialog`]; hot callers receive the
/// typed error instead of a panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FatalMigrationError {
    /// Connecting to the database failed at either connection point.
    ConnectFailed(String),
    /// Closing the post-migration connection failed.
    CloseFailed(String),
    /// The backup directory could not be created.
    BackupDirectoryCreate { dir: PathBuf, error: String },
    /// The backup directory path is a file.
    BackupDirectoryIsFile { dir: PathBuf },
    /// The backup directory is not writable.
    BackupDirectoryNotWritable { dir: PathBuf, error: String },
}

impl std::fmt::Display for FatalMigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConnectFailed(error) => {
                write!(f, "failed to connect to database: {error}")
            }
            Self::CloseFailed(error) => {
                write!(f, "failed to close database connection: {error}")
            }
            Self::BackupDirectoryCreate { dir, error } => {
                write!(
                    f,
                    "unable to create backup directory {}: {error}",
                    dir.display()
                )
            }
            Self::BackupDirectoryIsFile { dir } => {
                write!(f, "backup directory is a file: {}", dir.display())
            }
            Self::BackupDirectoryNotWritable { dir, error } => {
                write!(
                    f,
                    "backup directory {} is not writable: {error}",
                    dir.display()
                )
            }
        }
    }
}

impl std::error::Error for FatalMigrationError {}

impl FatalMigrationError {
    /// Report this fatal failure with the historical panic dialog
    /// and unwind, exactly as the inline dialog calls did before the
    /// typed seam. Cold start only.
    pub fn panic_dialog(self) -> ! {
        match self {
            Self::ConnectFailed(error) => {
                Err::<(), String>(error)
                    .expect_dialog(fl!("panic-failed-to-connect-to-database"));
                unreachable!("expect_dialog panics on the error it was given")
            }
            Self::CloseFailed(error) => {
                Err::<(), String>(error)
                    .expect_dialog(fl!("panic-failed-to-close-database-connection"));
                unreachable!("expect_dialog panics on the error it was given")
            }
            Self::BackupDirectoryCreate { dir, error } => {
                Err::<(), String>(error).expect_dialog(fl!(
                    "panic-unable-to-create-backup-directory",
                    dir = dir.to_string_lossy()
                ));
                unreachable!("expect_dialog panics on the error it was given")
            }
            Self::BackupDirectoryIsFile { dir } => {
                panic_dialog!(fl!(
                    "panic-backup-directory-is-a-file",
                    dir = dir.to_string_lossy()
                ));
            }
            Self::BackupDirectoryNotWritable { dir, error } => {
                panic_dialog!(fl!(
                    "panic-backup-directory-is-not-writable",
                    dir = dir.to_string_lossy(),
                    error = error
                ));
            }
        }
    }
}

/// Ensure that backup directory exists and is writable.
///
/// Uses the default backups directory under the Memospot data directory when
/// the configured User path is absent or unresolved. Failures are the
/// fatal backup-directory variants of [`FatalMigrationError`].
pub fn ensure_backup_directory(
    config: &Config,
    memospot_data: &Path,
) -> Result<PathBuf, FatalMigrationError> {
    let path = match UserPaths::from_env(memospot_data.to_path_buf())
        .backups_dir(config.memospot.backups.path.as_deref())
    {
        BackupsDirOutcome::Default(path) | BackupsDirOutcome::Resolved(path) => path,
    };

    if !path.exists() {
        std::fs::create_dir_all(&path).map_err(|error| {
            FatalMigrationError::BackupDirectoryCreate {
                dir: path.clone(),
                error: error.to_string(),
            }
        })?;
    }

    if path.is_file() {
        return Err(FatalMigrationError::BackupDirectoryIsFile { dir: path });
    }

    if let Err(error) = check_writable(&path) {
        return Err(FatalMigrationError::BackupDirectoryNotWritable {
            dir: path.clone(),
            error: error.to_string(),
        });
    }

    Ok(path)
}

/// Run database migrations.
///
/// Connect, close, and backup-directory failures return
/// [`FatalMigrationError`]; a failed migration run only warns and
/// returns normally so spawning continues, exactly as before.
pub async fn migrate_database(
    config: &Config,
    paths: &RuntimePaths,
) -> Result<(), FatalMigrationError> {
    if !config.memospot.migrations.enabled.unwrap_or_default() {
        warn!("database migration: disabled via configuration");
        return Ok(());
    }
    if !paths.memos_db_file.exists() {
        return Ok(());
    }

    let db_file = paths.memos_db_file.clone();
    let db_conn = sqlite::get_database_connection(&db_file)
        .await
        .map_err(|error| FatalMigrationError::ConnectFailed(error.to_string()))?;

    // The resource-path migrations relativize paths under these resolved
    // data directories. They are passed explicitly into the migrator;
    // migrations must not re-derive them (see `migration::Migrator::new`).
    let migrator = Migrator::new([paths.memos_data.clone(), paths.memospot_data.clone()]);

    let migration_amount = migrator
        .get_pending_migrations(&db_conn)
        .await
        .unwrap_or_default()
        .len();
    let _ = db_conn.close().await;
    if migration_amount == 0 {
        debug!("database migration: no pending migrations found");
        return Ok(());
    }

    if config.memospot.backups.enabled.unwrap_or_default() {
        // Directory preparation failure is fatal (typed, mapped by
        // the cold caller); the backup write itself only warns, as
        // before. Format and naming are the database-only backup's.
        let backups_dir = ensure_backup_directory(config, &paths.memospot_data)?;
        let datetime = local_now_stamp();
        let backup_name = format!("db-{datetime}-pre-migration.zst.zip");
        let backup_path = backups_dir.join(&backup_name);
        let start_time = Instant::now();
        let backup = crate::paired_backup::create_database_backup(
            &backups_dir,
            &paths.memos_db_file,
            &backup_name,
        );
        match backup.await {
            Ok(_) => {
                info!(
                    "database migration: backup completed. Operation took {:?}. Backup file: {}.",
                    start_time.elapsed(),
                    backup_path.to_string_lossy()
                );
            }
            Err(e) => {
                warn_dialog!(fl!("warn-failed-to-backup-database", error = e.to_string()));
            }
        }
    }

    let start_time = Instant::now();
    let db_file = paths.memos_db_file.clone();
    let db_conn = sqlite::get_database_connection(&db_file)
        .await
        .map_err(|error| FatalMigrationError::ConnectFailed(error.to_string()))?;

    if let Err(e) = migrator.up(&db_conn, None).await {
        warn_dialog!(fl!(
            "panic-failed-to-run-database-migrations",
            error = e.to_string()
        ));
    }
    db_conn
        .close()
        .await
        .map_err(|error| FatalMigrationError::CloseFailed(error.to_string()))?;

    info!(
        "database migration: Ran {} migrations in {:?}.",
        migration_amount,
        start_time.elapsed(),
    );
    Ok(())
}

/// Load the application configuration, creating the file when missing.
///
/// Non-interactive failures return [`StartupError`]. A malformed file
/// keeps the historical interactive recovery: the user may confirm a
/// reset (the bad file is backed up first) or abort startup.
pub fn load_config(config_path: &Path) -> Result<Config, StartupError> {
    if !config_path.exists() {
        Config::reset_file_blocking(config_path).map_err(|error| {
            StartupError::ConfigFileCreate {
                path: config_path.to_path_buf(),
                error: error.to_string(),
            }
        })?;
    }

    if config_path.is_dir() {
        return Err(StartupError::ConfigIsDirectory {
            path: config_path.to_path_buf(),
        });
    }

    if let Err(error) = check_writable(config_path) {
        return Err(StartupError::ConfigNotWritable {
            path: config_path.to_path_buf(),
            error: error.to_string(),
        });
    }

    let mut cfg_reader = Config::init(config_path);
    if let Err(e) = cfg_reader {
        let user_confirmed = confirm_dialog(
            fl!("prompt-config-error-title").as_str(),
            fl!("prompt-config-error-message", error = e.limit_width()).as_str(),
            MessageType::Warning,
        );

        if !user_confirmed {
            panic_dialog!(fl!("panic-config-error"));
        }

        let now = local_now_stamp();
        fs::copy(
            config_path,
            config_path.with_extension(format!("{now}.yaml")),
        )
        .expect_dialog(fl!("panic-config-unable-to-backup"));

        Config::reset_file_blocking(config_path)
            .expect_dialog(fl!("panic-config-unable-to-reset"));

        cfg_reader = Ok(Config::default());
    }
    let mut cfg = cfg_reader.expect_dialog(fl!("panic-config-parse-error"));
    cfg.memos.normalize();
    Ok(cfg)
}

fn local_now_stamp() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y%m%d-%H%M%S")
        .to_string()
}
