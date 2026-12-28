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
async fn compressible_artifacts_are_stored_smaller_than_their_sources() {
    // GIVEN highly compressible binary and dist contents (the
    // tiny fixtures would not beat zip overhead)
    let layout = layout(true, true).await;
    let binary_bytes = vec![b'a'; 256 * 1024];
    std::fs::write(&layout.binary_path, &binary_bytes).expect("binary fixture");
    let dist_bytes = vec![b'x'; 64 * 1024];
    std::fs::write(
        layout.working_dir.join("dist").join("index.html"),
        &dist_bytes,
    )
    .expect("index fixture");

    // WHEN a paired backup is created THEN the binary and dist
    // archives store far fewer bytes than the artifacts they
    // hold, each as a zstd zip entry
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    assert_eq!(manifest.binary.size, binary_bytes.len() as u64);
    assert!(
        manifest.binary.stored_size < manifest.binary.size,
        "binary archive {} bytes must beat {} source bytes",
        manifest.binary.stored_size,
        manifest.binary.size
    );
    let dist = manifest.dist.clone().expect("dist recorded");
    assert!(
        dist.stored_size < dist.total_size,
        "dist archive {} bytes must beat {} source bytes",
        dist.stored_size,
        dist.total_size
    );
    let backup_dir = layout.backup_dir(&manifest);
    let binary_archive = ZipFileReader::new(backup_dir.join("memos.zst.zip"))
        .await
        .expect("open binary archive");
    assert_eq!(binary_archive.file().entries().len(), 1);
    assert_eq!(
        binary_archive.file().entries()[0].compression(),
        async_zip::Compression::Zstd
    );
    let dist_archive = ZipFileReader::new(backup_dir.join("dist.zst.zip"))
        .await
        .expect("open dist archive");
    assert!(
        dist_archive
            .file()
            .entries()
            .iter()
            .filter(|entry| !entry.dir().unwrap_or(false))
            .all(|entry| entry.compression() == async_zip::Compression::Zstd),
        "every dist file entry is zstd-compressed"
    );

    // AND the compressed pair still verifies clean (restore of
    // the exact captured bytes is covered by the round-trip test)
    assert_eq!(
        verify_paired_backup(&backup_dir).await.expect("verify"),
        manifest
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
