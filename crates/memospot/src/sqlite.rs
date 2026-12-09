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
mod tests {
    use super::*;
    use sea_orm::sqlx::sqlite::SqliteConnectOptions;
    use sea_orm::{DbBackend, Statement};
    use std::path::PathBuf;
    use std::str::FromStr;

    // The Windows separator branch only compiles in on Windows; windows CI
    // runners cover it through the public connection seam below as well.
    #[cfg(windows)]
    #[test]
    fn sqlite_url_uses_forward_slashes_for_windows_paths() {
        // GIVEN a Windows database path with backslash separators, as
        // produced by PathBuf joins under %LOCALAPPDATA%
        let db = PathBuf::from(r"C:\Users\sofia\AppData\Local\memospot\memos_prod.db");

        // WHEN building the connection URL
        let url = sqlite_url(&db);

        // THEN the URL has forward-slash separators, passes the Url::parse
        // gate SeaORM applies, and sqlx recovers the intended filename
        assert_eq!(
            url,
            "sqlite://C:/Users/sofia/AppData/Local/memospot/memos_prod.db"
        );
        assert!(url::Url::parse(&url).is_ok());
        let opts = SqliteConnectOptions::from_str(&url).expect("sqlx parse");
        assert_eq!(
            opts.get_filename(),
            Path::new("C:/Users/sofia/AppData/Local/memospot/memos_prod.db")
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn sqlite_url_preserves_posix_backslashes_as_filename_data() {
        // GIVEN a POSIX path whose directory name contains a literal backslash
        let db = PathBuf::from(r"/tmp/a\b/memos_prod.db");

        // WHEN building the connection URL
        let url = sqlite_url(&db);

        // THEN the backslash is percent-encoded and sqlx recovers the same
        // file instead of a redirected path
        assert_eq!(url, "sqlite:///tmp/a%5Cb/memos_prod.db");
        let opts = SqliteConnectOptions::from_str(&url).expect("sqlx parse");
        assert_eq!(opts.get_filename(), db.as_path());
    }

    #[test]
    fn sqlite_url_leaves_posix_paths_unchanged() {
        // GIVEN an absolute POSIX database path
        let db = PathBuf::from("/home/alice/.local/share/memospot/memos_prod.db");

        // WHEN building the connection URL
        let url = sqlite_url(&db);

        // THEN the path is appended verbatim
        assert_eq!(
            url,
            "sqlite:///home/alice/.local/share/memospot/memos_prod.db"
        );
    }

    #[test]
    fn sqlite_url_percent_encodes_url_special_characters() {
        // GIVEN a path containing characters with URL or percent-decoding
        // meaning, plus a multi-byte (C1) control character
        let db = PathBuf::from("/tmp/memo spot?#100%\u{85}.db");

        // WHEN building the connection URL
        let url = sqlite_url(&db);

        // THEN each special character is percent-encoded exactly once (the
        // C1 control as its two UTF-8 bytes) and sqlx recovers the path
        assert_eq!(url, "sqlite:///tmp/memo%20spot%3F%23100%25%C2%85.db");
        let opts = SqliteConnectOptions::from_str(&url).expect("sqlx parse");
        assert_eq!(opts.get_filename(), db.as_path());
    }

    #[tokio::test]
    async fn get_database_connection_opens_existing_file_with_special_name() {
        // GIVEN an existing database file whose name needs URL encoding
        // (only characters legal in filenames on every supported platform)
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("memo spot#100%.db");
        tokio::fs::write(&db, b"").await.expect("write db");

        // WHEN connecting to it
        let conn = get_database_connection(&db).await.expect("connect");

        // THEN SQLite reports the intended file as the opened database
        let stmt = Statement::from_string(DbBackend::Sqlite, "PRAGMA database_list");
        let row = conn
            .query_one_raw(stmt)
            .await
            .expect("database_list")
            .expect("database_list row");
        let opened: String = row.try_get("", "file").expect("file column");
        // SQLite reports the canonicalized path (symlinks resolved, e.g.
        // /var -> /private/var in macOS temp dirs); canonicalize both sides
        // so the comparison holds on every platform.
        let opened = std::fs::canonicalize(&opened).expect("canonicalize opened file");
        let expected = std::fs::canonicalize(&db).expect("canonicalize intended file");
        assert_eq!(
            opened, expected,
            "opened file differs from the intended database file"
        );

        conn.close().await.expect("close");
    }
}
