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
