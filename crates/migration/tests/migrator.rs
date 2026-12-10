use migration::sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement, Value,
};
use migration::{Migrator, MigratorTraitSelf};
use std::path::Path;
use tempfile::TempDir;

fn sqlite_url(db: &Path) -> String {
    // Forward slashes parse on every platform and SQLite accepts them
    // (see the app's connection helper for the full encoding rules).
    let path = db.to_string_lossy().replace('\\', "/");
    format!("sqlite://{path}")
}

async fn open_db(create_table_sql: &str) -> (TempDir, DatabaseConnection) {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("memos.db");
    std::fs::write(&db_path, b"").expect("create database file");
    let db = Database::connect(sqlite_url(&db_path))
        .await
        .expect("connect");
    db.execute_unprepared(create_table_sql)
        .await
        .expect("create table");
    (dir, db)
}

fn text_value(value: String) -> Value {
    Value::String(Some(value))
}

/// Absolute stored path under `data_directory`, built with platform
/// separators so it matches the migrator's normalized prefix everywhere.
fn stored_path(data_directory: &Path, segments: &[&str]) -> String {
    let mut path = data_directory.to_path_buf();
    for segment in segments {
        path.push(segment);
    }
    path.to_string_lossy().into_owned()
}

async fn path_value(db: &DatabaseConnection, column: &str, id: i32) -> String {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!("SELECT {column} FROM resource WHERE id = ?"),
            [id.into()],
        ))
        .await
        .expect("query resource")
        .expect("resource row should exist");
    row.try_get("", column).expect("path column")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_path_migration_relativizes_under_explicitly_supplied_data_directory() {
    // GIVEN a database with the v0.22 resource schema (full columns:
    // the migration hydrates its entity model, and defaults keep the
    // non-path columns out of the insert)
    let (dir, db) = open_db(
        "CREATE TABLE resource (\
         id INTEGER PRIMARY KEY, \
         creator_id INTEGER NOT NULL DEFAULT 0, \
         created_ts INTEGER NOT NULL DEFAULT 0, \
         updated_ts INTEGER NOT NULL DEFAULT 0, \
         filename TEXT NOT NULL DEFAULT '', \
         blob BLOB, \
         type TEXT NOT NULL DEFAULT '', \
         size INTEGER NOT NULL DEFAULT 0, \
         memo_id INTEGER, \
         uid TEXT NOT NULL DEFAULT '', \
         storage_type TEXT NOT NULL DEFAULT '', \
         reference TEXT NOT NULL, \
         payload TEXT NOT NULL DEFAULT '');",
    )
    .await;
    // Platform-native base so `stored_path` separators match the
    // migrator's normalized prefix on every OS.
    let data_directory = dir.path().join("memospot-data");
    let assets_path = stored_path(&data_directory, &["assets", "2024", "05", "image.png"]);
    let attachments_path = stored_path(&data_directory, &["attachments", "pic.png"]);
    // Bound parameters: temp roots may contain SQL-special characters
    // such as apostrophes on some platforms.
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO resource (id, blob, reference) VALUES \
         (?, NULL, ?), (?, NULL, ?), (?, NULL, ?), (?, NULL, ?)",
        [
            Value::Int(Some(1)),
            text_value(assets_path),
            Value::Int(Some(2)),
            text_value(attachments_path),
            Value::Int(Some(3)),
            text_value("assets/already-relative.png".to_string()),
            Value::Int(Some(4)),
            text_value("https://example.com/assets/remote.png".to_string()),
        ],
    ))
    .await
    .expect("insert resources");

    // WHEN migrations run with the resolved data directory supplied explicitly
    let migrator = Migrator::new([data_directory]);
    migrator.up(&db, None).await.expect("run migrations");

    // THEN absolute paths under that directory are relative
    assert_eq!(
        path_value(&db, "reference", 1).await,
        "assets/2024/05/image.png"
    );
    assert_eq!(path_value(&db, "reference", 2).await, "attachments/pic.png");
    // AND already-relative and remote paths are untouched
    assert_eq!(
        path_value(&db, "reference", 3).await,
        "assets/already-relative.png"
    );
    assert_eq!(
        path_value(&db, "reference", 4).await,
        "https://example.com/assets/remote.png"
    );
    // AND every migration is recorded as applied
    assert_eq!(
        migrator
            .get_pending_migrations(&db)
            .await
            .expect("pending migrations")
            .len(),
        0
    );

    db.close().await.expect("close database");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_resource_path_migration_relativizes_internal_paths() {
    // GIVEN a database with the pre-v0.22 resource schema
    let (dir, db) = open_db(
        "CREATE TABLE resource (\
         id INTEGER PRIMARY KEY, \
         creator_id INTEGER NOT NULL DEFAULT 0, \
         created_ts INTEGER NOT NULL DEFAULT 0, \
         updated_ts INTEGER NOT NULL DEFAULT 0, \
         filename TEXT NOT NULL DEFAULT '', \
         blob BLOB, \
         external_link TEXT NOT NULL DEFAULT '', \
         type TEXT NOT NULL DEFAULT '', \
         size INTEGER NOT NULL DEFAULT 0, \
         internal_path TEXT NOT NULL, \
         memo_id INTEGER);",
    )
    .await;
    // Platform-native base so `stored_path` separators match the
    // migrator's normalized prefix on every OS.
    let data_directory = dir.path().join("memospot-data");
    let assets_path = stored_path(&data_directory, &["assets", "2024", "05", "image.png"]);
    let attachments_path = stored_path(&data_directory, &["attachments", "pic.png"]);
    // Bound parameters: temp roots may contain SQL-special characters
    // such as apostrophes on some platforms.
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO resource (id, blob, internal_path) VALUES \
         (?, NULL, ?), (?, NULL, ?), (?, NULL, ?)",
        [
            Value::Int(Some(1)),
            text_value(assets_path),
            Value::Int(Some(2)),
            text_value(attachments_path),
            Value::Int(Some(3)),
            text_value("assets/already-relative.png".to_string()),
        ],
    ))
    .await
    .expect("insert resources");

    // WHEN migrations run with the resolved data directory supplied explicitly
    let migrator = Migrator::new([data_directory]);
    migrator.up(&db, None).await.expect("run migrations");

    // THEN absolute internal paths under that directory are relative
    assert_eq!(
        path_value(&db, "internal_path", 1).await,
        "assets/2024/05/image.png"
    );
    assert_eq!(
        path_value(&db, "internal_path", 2).await,
        "attachments/pic.png"
    );
    // AND already-relative paths are untouched
    assert_eq!(
        path_value(&db, "internal_path", 3).await,
        "assets/already-relative.png"
    );
    // AND every migration is recorded as applied
    assert_eq!(
        migrator
            .get_pending_migrations(&db)
            .await
            .expect("pending migrations")
            .len(),
        0
    );

    db.close().await.expect("close database");
}
