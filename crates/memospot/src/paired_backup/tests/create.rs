use super::super::*;
use super::support::*;
use async_zip::tokio::read::fs::ZipFileReader;

#[tokio::test]
async fn database_only_backup_keeps_the_pre_migration_zip_format() {
    // GIVEN a database with WAL and SHM siblings
    let layout = layout(true, false).await;
    std::fs::write(layout.database_path.with_extension("db-wal"), b"wal bytes").expect("wal");
    std::fs::write(layout.database_path.with_extension("db-shm"), b"shm").expect("shm");

    // WHEN a database-only backup is created THEN the archive
    // holds the same entries the pre-migration backup always held
    let target = create_database_backup(
        &layout.backups_dir,
        &layout.database_path,
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("database backup");
    assert_eq!(
        target,
        layout
            .backups_dir
            .join("db-20260101-000000-pre-migration.zst.zip")
    );
    let reader = ZipFileReader::new(&target).await.expect("open zip");
    let names: Vec<String> = reader
        .file()
        .entries()
        .iter()
        .map(|entry| entry.filename().as_str().expect("name").to_string())
        .collect();
    assert_eq!(
        names,
        ["memos_prod.db", "memos_prod.db-wal", "memos_prod.db-shm"]
    );
}

#[tokio::test]
async fn backup_directory_failure_is_a_typed_error_not_a_panic() {
    // GIVEN a backups path under a regular file, so directory
    // preparation cannot succeed
    let layout = layout(false, false).await;
    let blocker = layout.dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("blocker file");
    let impossible = blocker.join("backups");

    // WHEN either creation runs THEN it returns the typed error
    let database_error = create_database_backup(&impossible, &layout.database_path, "db.zip")
        .await
        .expect_err("database backup must fail");
    assert!(matches!(
        database_error,
        BackupError::DirectoryCreate { .. }
    ));

    let mut request = layout.request();
    request.backups_dir = impossible;
    request.dist_source = None;
    let paired_error = create_paired_backup(&request)
        .await
        .expect_err("paired backup must fail");
    assert!(matches!(paired_error, BackupError::DirectoryCreate { .. }));
}

#[tokio::test]
async fn incomplete_temporaries_are_invisible_to_listing() {
    // GIVEN a leftover temporary directory and a directory with no
    // manifest beside a real backup
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let paired = layout.backups_dir.join("paired");
    std::fs::create_dir_all(paired.join(".tmp-paired-incomplete")).expect("temp dir");
    std::fs::create_dir_all(paired.join("paired-no-manifest")).expect("manifestless dir");

    // WHEN listing THEN only the completed backup appears
    let listings = list_paired_backups(&layout.backups_dir).expect("list");
    assert_eq!(listings.len(), 1);
    assert_eq!(listings[0].backup_id, manifest.backup_id);
}
