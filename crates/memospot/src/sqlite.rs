use anyhow::{Result, anyhow};
use log::debug;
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

/// Checkpoint the WAL and verify the main database file holds the
/// committed state.
///
/// Success requires a completed `wal_checkpoint(TRUNCATE)` and a
/// `-wal` file that is absent or zero-size afterwards; anything else
/// (connection or checkpoint errors, a non-empty WAL, timeout) is an
/// error. The database file must exist: callers handle the absent
/// database case themselves. Retries are bounded by the same 5 s
/// budget the shutdown wait used, and run only while a `-wal` file
/// is present: with no WAL to clear, a failed attempt fails fast
/// instead of holding shutdown (or a backup) for the full budget.
pub async fn checkpoint_verified(db_file: &Path) -> Result<(), anyhow::Error> {
    const INTERVAL_MS: u64 = 100;
    const TIMEOUT_MS: u128 = 5_000;

    if !db_file.exists() {
        return Err(anyhow!("database file does not exist"));
    }

    let wal = db_file.with_extension("db-wal");
    debug!("checkpointing WAL…");

    let time_start = tokio::time::Instant::now();
    let mut last_error: Option<anyhow::Error>;
    let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(INTERVAL_MS));
    loop {
        match checkpoint(db_file).await {
            Ok(()) => {
                let wal_is_clear = match std::fs::metadata(&wal) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                    Ok(metadata) => metadata.len() == 0,
                    Err(_) => false,
                };
                if wal_is_clear {
                    debug!(
                        "checkpoint took <{} ms. Database closed.",
                        time_start.elapsed().as_millis()
                    );
                    return Ok(());
                }
                last_error = Some(anyhow!("WAL file is still present after checkpoint"));
            }
            Err(error) => {
                last_error = Some(error);
                if std::fs::metadata(&wal).is_err() {
                    break;
                }
            }
        }
        if time_start.elapsed().as_millis() > TIMEOUT_MS {
            break;
        }
        interval.tick().await;
    }

    Err(match last_error {
        Some(error) => error,
        None => anyhow!("operation timed out"),
    })
}

/// Run SQLite `integrity_check` against a database file (with
/// any `-wal` sibling present, so WAL frames are included in
/// the checked state). Success requires exactly the `ok` row;
/// any reported problem, a missing row, or a connection failure
/// is an error naming the findings. The caller owns the file:
/// opening it read-write may checkpoint its WAL on close.
pub async fn integrity_check(db_file: &Path) -> Result<(), anyhow::Error> {
    let connection = get_database_connection(db_file).await?;
    let stmt = sea_orm::Statement::from_string(
        sea_orm::DbBackend::Sqlite,
        "PRAGMA integrity_check".to_string(),
    );
    let rows = connection.query_all_raw(stmt).await?;
    let mut messages: Vec<String> = Vec::new();
    for row in &rows {
        messages.push(
            row.try_get::<String>("", "integrity_check")
                .unwrap_or_else(|_| "<unreadable integrity_check row>".to_string()),
        );
    }
    connection.close().await?;
    if messages.len() == 1 && messages[0] == "ok" {
        Ok(())
    } else if messages.is_empty() {
        Err(anyhow!("integrity_check reported no result"))
    } else {
        Err(anyhow!("integrity_check failed: {}", messages.join("; ")))
    }
}

#[cfg(test)]
mod tests;
