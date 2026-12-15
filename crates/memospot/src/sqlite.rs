use anyhow::{Result, anyhow};
use log::{debug, warn};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
use std::path::Path;

/// Build the SQLite connection URL for a database file path.
///
/// SeaORM rejects connection strings that fail `url::Url::parse`. Since
/// `url` 2.5.9 a backslash no longer terminates the authority of a
/// non-special scheme, so a Windows path such as
/// `C:\Users\<user>\AppData\Local\memospot\memos_prod.db` fails to parse as
/// an invalid port. On Windows, normalize separators to forward slashes,
/// which parse on every platform and which SQLite accepts. On other
/// platforms a backslash is a legal filename character, so percent-encode
/// it to preserve the intended file. Characters that would alter URL
/// structure (or be percent-decoded by sqlx when recovering the filename)
/// are likewise percent-encoded; sqlx decodes them when opening the file.
fn sqlite_url(db: &Path) -> String {
    let backslash = if cfg!(windows) { "/" } else { "%5C" };
    let mut url = String::from("sqlite://");
    for ch in db.to_string_lossy().chars() {
        match ch {
            '%' => url.push_str("%25"),
            '?' => url.push_str("%3F"),
            '#' => url.push_str("%23"),
            ' ' => url.push_str("%20"),
            '\\' => url.push_str(backslash),
            c if c.is_control() => {
                // Encode the UTF-8 bytes, not the code point: C1 controls
                // (U+0080+) are multi-byte, and sqlx percent-decodes to bytes
                // before requiring valid UTF-8.
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).as_bytes() {
                    url.push_str(&format!("%{byte:02X}"));
                }
            }
            c => url.push(c),
        }
    }
    url
}

/// Get a database connection using SeaORM.
pub async fn get_database_connection(db: &Path) -> Result<DatabaseConnection, anyhow::Error> {
    let database_url = sqlite_url(db);
    let mut opt = ConnectOptions::new(&database_url);

    opt.sqlx_logging(
        cfg!(debug_assertions)
            && [
                std::env::var("RUST_LOG").is_ok_and(|x| x.to_lowercase().contains("sea_orm")),
                std::env::var("MEMOSPOT_DEBUG_SQL").is_ok(),
            ]
            .iter()
            .any(|&x| x),
    );

    let db = Database::connect(opt).await?;
    if database_url.starts_with("sqlite") {
        let pragmas = [
            "PRAGMA foreign_keys = 0;",
            "PRAGMA cache_size = -16000;",
            "PRAGMA busy_timeout = 10000;",
        ]
        .join("\n");

        db.execute_unprepared(pragmas.as_str()).await?;
    }
    Ok(db)
}

/// Checkpoint database WAL.
///
/// Memos' currently not being gracefully shutdown on Windows, so we're checkpointing the
/// database WAL manually right before closing the app to ensure that all new
/// data is commited to the main database and that it's properly closed.
pub async fn checkpoint(db: &Path) -> Result<(), anyhow::Error> {
    let connection = get_database_connection(db).await?;
    connection
        .execute_unprepared("PRAGMA wal_checkpoint(TRUNCATE);")
        .await?;
    connection.close().await?;
    Ok(())
}

/// Wait for database checkpoint.
///
/// This is a blocking function.
pub async fn wait_checkpoint(db_file: &Path) {
    const INTERVAL_MS: u64 = 100;
    const TIMEOUT_MS: u128 = 5_000;

    debug!("checkpointing WAL…");
    let wal = &db_file.with_extension("db-wal");
    if !wal.exists() {
        debug!("checkpoint is not needed");
        return;
    }

    let time_start = tokio::time::Instant::now();
    let mut last_error: Option<anyhow::Error> = None;
    let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(INTERVAL_MS));
    while wal.exists() {
        if time_start.elapsed().as_millis() > TIMEOUT_MS {
            last_error = anyhow!("operation timed out").into();
            break;
        }
        interval.tick().await;
        if let Err(e) = checkpoint(db_file).await {
            last_error = e.into()
        }
    }

    match last_error {
        Some(e) => {
            warn!("failed to checkpoint WAL: {e}. Giving up after {TIMEOUT_MS} ms.");
        }
        None => {
            debug!(
                "checkpoint took <{} ms. Database closed.",
                time_start.elapsed().as_millis()
            );
        }
    }
}

#[cfg(test)]
mod tests;
