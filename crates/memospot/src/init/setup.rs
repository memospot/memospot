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
use crate::zip;
use config::Config;
use dialog::*;
use homedir::HomeDirExt;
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

/// Ensure that backup directory exists and is writable.
///
/// Use Memospot data directory if user-provided path is empty or ".".
/// Optionally, resolve a user-provided directory.
pub fn ensure_backup_directory(config: &Config, memospot_data: &Path) -> PathBuf {
    let folder_name = "backups";
    let default_path = memospot_data.join(folder_name);

    let cfg_path = config
        .memospot
        .backups
        .path
        .as_ref()
        .map(|s| s.as_str().trim())
        .unwrap_or("");

    // Use default directory if user-provided path is empty or ".".
    // Prevents resolving data path to a non-writable directory,
    // like /usr/local/bin or "Program Files".
    let path: PathBuf = if cfg_path.is_empty() || cfg_path == "." || cfg_path == folder_name {
        default_path
    } else {
        match PathBuf::from(cfg_path).expand_home() {
            Ok(expanded_path) => PathResolver::from_env()
                .absolute(expanded_path)
                .unwrap_or_else(|error| {
                    warn!("failed to resolve the backup directory: {error}");
                    default_path
                }),
            Err(error) => {
                warn!("failed to expand the backup directory: {error}");
                default_path
            }
        }
    };

    if !path.exists() {
        std::fs::create_dir_all(&path).expect_dialog(fl!(
            "panic-unable-to-create-backup-directory",
            dir = path.to_string_lossy()
        ));
    }

    if path.is_file() {
        panic_dialog!(fl!(
            "panic-backup-directory-is-a-file",
            dir = path.to_string_lossy()
        ));
    }

    if let Err(error) = check_writable(&path) {
        panic_dialog!(fl!(
            "panic-backup-directory-is-not-writable",
            dir = path.to_string_lossy(),
            error = error.to_string()
        ));
    }

    path
}

/// Run database migrations.
pub async fn migrate_database(config: &Config, paths: &RuntimePaths) {
    if !config.memospot.migrations.enabled.unwrap_or_default() {
        warn!("database migration: disabled via configuration");
        return;
    }
    if !paths.memos_db_file.exists() {
        return;
    }

    let db_file = paths.memos_db_file.clone();
    let db_conn = sqlite::get_database_connection(&db_file)
        .await
        .expect_dialog(fl!("panic-failed-to-connect-to-database"));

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
        return;
    }

    if config.memospot.backups.enabled.unwrap_or_default() {
        let backup_path = ensure_backup_directory(config, &paths.memospot_data);
        let datetime = local_now_stamp();
        let backup_name = format!("db-{datetime}-pre-migration.zst.zip");
        let backup_path = backup_path.join(&backup_name);
        let start_time = Instant::now();
        let backup =
            zip::related_files(&paths.memos_db_file, &["db-wal", "db-shm"], &backup_path);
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
        .expect_dialog(fl!("panic-failed-to-connect-to-database"));

    if let Err(e) = migrator.up(&db_conn, None).await {
        warn_dialog!(fl!(
            "panic-failed-to-run-database-migrations",
            error = e.to_string()
        ));
    }
    db_conn
        .close()
        .await
        .expect_dialog(fl!("panic-failed-to-close-database-connection"));

    info!(
        "database migration: Ran {} migrations in {:?}.",
        migration_amount,
        start_time.elapsed(),
    );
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
