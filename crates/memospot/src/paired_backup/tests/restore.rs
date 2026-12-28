use super::super::*;
use super::support::*;

#[tokio::test]
async fn paired_backup_round_trips_binary_database_and_dist() {
    // GIVEN a live layout: WAL database, active binary, dist tree
    let layout = layout(true, true).await;

    // WHEN a paired backup is created THEN the manifest records the
    // pair and creation checkpointed the WAL into the captured db
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let db_bytes_before = std::fs::read(&layout.database_path).expect("db readable");
    assert_eq!(manifest.schema_version, 2);
    assert!(manifest.backup_id.starts_with("paired-"));
    assert!(manifest.backup_id.contains("-0.25.0-0.26.0-"));
    assert_eq!(manifest.binary_origin, BinaryOrigin::Override);
    assert_eq!(
        manifest.binary_source.repo.as_deref(),
        Some("usememos/memos")
    );
    assert_eq!(manifest.from_version.as_deref(), Some("0.25.0"));
    assert_eq!(manifest.to_version.as_deref(), Some("0.26.0"));
    let database = manifest.database.clone().expect("database recorded");
    assert_eq!(database.file_name, "memos_prod.db");
    let dist = manifest.dist.clone().expect("dist recorded");
    assert_eq!(dist.file_count, 2);
    assert_eq!(dist.total_size, (INDEX_HTML.len() + APP_JS.len()) as u64);
    assert_eq!(
        manifest.source_db_path,
        std::path::absolute(&layout.database_path).expect("absolute")
    );
    assert_eq!(
        manifest.source_dist_path,
        Some(std::path::absolute(layout.working_dir.join("dist")).expect("absolute"))
    );
    // THEN every artifact is stored as a compressed archive, no
    // raw copies remain, and each record's stored size is the
    // archive's size on disk while sha256/size stay decompressed
    let backup_dir = layout.backup_dir(&manifest);
    let stored = |name: &str| backup_dir.join(name);
    assert!(stored("memos.zst.zip").is_file());
    assert!(stored("memos_prod.db.zst.zip").is_file());
    assert!(stored("dist.zst.zip").is_file());
    assert!(!stored("memos").exists());
    assert!(!stored("memos_prod.db").exists());
    assert!(!stored("dist").exists());
    assert_eq!(
        manifest.binary.stored_size,
        std::fs::metadata(stored("memos.zst.zip"))
            .expect("binary archive")
            .len()
    );
    assert_eq!(
        database.stored_size,
        std::fs::metadata(stored("memos_prod.db.zst.zip"))
            .expect("db archive")
            .len()
    );
    assert_eq!(
        dist.stored_size,
        std::fs::metadata(stored("dist.zst.zip"))
            .expect("dist archive")
            .len()
    );
    assert_eq!(manifest.binary.size, BINARY_BYTES.len() as u64);
    assert_eq!(database.size, db_bytes_before.len() as u64);

    // THEN listing shows the one restorable backup and verification
    // recomputes every hash clean
    let listings = list_paired_backups(&layout.backups_dir).expect("list");
    assert_eq!(listings.len(), 1);
    assert_eq!(listings[0].backup_id, manifest.backup_id);
    assert!(listings[0].restorable);
    assert_eq!(
        verify_paired_backup(&backup_dir).await.expect("verify"),
        manifest
    );

    // WHEN the destinations are dirtied and the backup restored
    // under a stopped proof
    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(destination.override_binary_path.parent().expect("parent"))
        .expect("override dir");
    std::fs::write(&destination.override_binary_path, b"junk binary").expect("junk binary");
    std::fs::write(&destination.database_path, b"junk db").expect("junk db");
    std::fs::write(layout.database_path.with_extension("db-wal"), b"junk wal")
        .expect("junk wal");
    std::fs::write(layout.database_path.with_extension("db-shm"), b"junk shm")
        .expect("junk shm");
    std::fs::create_dir_all(destination.override_dist_path.join("stale")).expect("stale dist");
    std::fs::write(destination.override_dist_path.join("stale.txt"), b"stale")
        .expect("stale file");

    let restored =
        restore_paired_backup(&backup_dir, &destination, verified_not_running_proof())
            .await
            .expect("restore");

    // THEN binary, database, and dist match the captured artifacts,
    // the WAL/SHM sidecars are gone, the stale dist file is gone,
    // and the backup itself was not mutated
    assert_eq!(restored, manifest);
    assert_eq!(
        std::fs::read(&destination.override_binary_path).expect("binary"),
        BINARY_BYTES
    );
    assert_eq!(
        std::fs::read(&destination.database_path).expect("db"),
        db_bytes_before
    );
    assert!(!layout.database_path.with_extension("db-wal").exists());
    assert!(!layout.database_path.with_extension("db-shm").exists());
    assert_eq!(
        std::fs::read(destination.override_dist_path.join("index.html")).expect("index"),
        INDEX_HTML
    );
    assert_eq!(
        std::fs::read(destination.override_dist_path.join("assets").join("app.js"))
            .expect("app"),
        APP_JS
    );
    assert!(!destination.override_dist_path.join("stale.txt").exists());
    assert!(
        destination.override_dist_path.join("empty-dir").is_dir(),
        "empty dist directories survive the compressed round trip"
    );
    assert_eq!(
        verify_paired_backup(&backup_dir)
            .await
            .expect("verify again"),
        manifest
    );
}

#[tokio::test]
async fn restore_of_absent_database_and_dist_removes_destinations() {
    // GIVEN a layout with no database file and no dist tree, with
    // stale destinations already in place
    let layout = layout(false, false).await;
    let mut request = layout.request();
    request.dist_source = None;
    let manifest = create_paired_backup(&request).await.expect("paired backup");
    assert_eq!(manifest.database, None);
    assert_eq!(manifest.dist, None);
    assert_eq!(manifest.source_dist_path, None);

    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(layout.database_path.parent().expect("parent")).expect("data dir");
    std::fs::write(&destination.database_path, b"stale db").expect("stale db");
    std::fs::write(layout.database_path.with_extension("db-wal"), b"stale wal")
        .expect("stale wal");
    std::fs::write(layout.database_path.with_extension("db-shm"), b"stale shm")
        .expect("stale shm");
    std::fs::create_dir_all(&destination.override_dist_path).expect("stale dist");
    std::fs::write(destination.override_dist_path.join("old.txt"), b"old")
        .expect("stale dist file");

    // WHEN restored THEN absent artifacts delete their destinations
    // while the binary still lands in the override location
    restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_checkpoint_proof(),
    )
    .await
    .expect("restore");

    assert!(!destination.database_path.exists());
    assert!(!layout.database_path.with_extension("db-wal").exists());
    assert!(!layout.database_path.with_extension("db-shm").exists());
    assert!(!destination.override_dist_path.exists());
    assert_eq!(
        std::fs::read(&destination.override_binary_path).expect("binary"),
        BINARY_BYTES
    );
}

#[tokio::test]
async fn restore_refuses_a_drifted_database_destination() {
    // GIVEN a verified backup and a destination database path that
    // is not the manifest's recorded source
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let mut destination = layout.destination(&manifest);
    destination.database_path = layout.dir.path().join("elsewhere").join("memos_prod.db");

    // WHEN restore runs THEN the drift gate refuses before any
    // artifact is replaced
    let error = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await
    .expect_err("restore must refuse drift");
    assert!(matches!(error, BackupError::DatabasePathDrift { .. }));
    assert!(!destination.override_binary_path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn restore_aborts_when_the_destination_cannot_be_copied_aside() {
    // GIVEN an absent-database backup whose stale destination
    // database sits in a read-only directory, so copying it aside
    // (and any later deletion) must fail during staging
    let layout = layout(false, false).await;
    let mut request = layout.request();
    request.dist_source = None;
    let manifest = create_paired_backup(&request).await.expect("paired backup");
    let destination = layout.destination(&manifest);
    std::fs::write(&destination.database_path, b"stale db").expect("stale db");
    let data_dir = destination.database_path.parent().expect("data dir");
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(data_dir).expect("metadata").permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(data_dir, permissions).expect("readonly dir");
    }

    // WHEN restore runs THEN staging surfaces a typed error and
    // the stale db is not silently resurrected or removed
    let result = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await;

    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(data_dir).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(data_dir, permissions).expect("restore writable dir");
    }
    assert!(matches!(result, Err(BackupError::Io { .. })));
    assert!(destination.database_path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn restore_aborts_before_commit_when_a_sidecar_cannot_be_staged() {
    // GIVEN a restore destination whose WAL sits in a read-only
    // directory, so staging the sidecar aside must fail
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let destination = layout.destination(&manifest);
    std::fs::write(&destination.database_path, b"sentinel db").expect("sentinel db");
    let wal = layout.database_path.with_extension("db-wal");
    std::fs::write(&wal, b"sentinel wal").expect("sentinel wal");
    let data_dir = destination.database_path.parent().expect("data dir");
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(data_dir).expect("metadata").permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(data_dir, permissions).expect("readonly dir");
    }

    // WHEN restore runs THEN it aborts before committing anything:
    // the database and WAL are untouched under their real names
    let result = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await;

    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(data_dir).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(data_dir, permissions).expect("restore writable dir");
    }
    assert!(matches!(result, Err(BackupError::Io { .. })));
    assert_eq!(
        std::fs::read(&destination.database_path).expect("db"),
        b"sentinel db"
    );
    assert_eq!(std::fs::read(&wal).expect("wal"), b"sentinel wal");
}

#[cfg(unix)]
#[tokio::test]
async fn restore_cleans_the_dist_temp_when_tree_staging_fails() {
    // GIVEN a restore destination whose override-dist parent is
    // read-only, so copying the dist tree into its temp fails
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let mut destination = layout.destination(&manifest);
    destination.override_dist_path = layout.dir.path().join("dist-parent").join("dist");
    let dist_parent = destination
        .override_dist_path
        .parent()
        .expect("dist parent");
    std::fs::create_dir_all(dist_parent).expect("dist parent dir");
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(dist_parent)
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(dist_parent, permissions).expect("readonly dir");
    }

    // WHEN restore runs THEN it fails and leaves no dist temp tree
    // or staged sidecar residue behind
    let result = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await;

    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(dist_parent)
            .expect("metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(dist_parent, permissions).expect("restore writable dir");
    }
    assert!(matches!(result, Err(BackupError::Io { .. })));
    assert!(!dist_parent.join(".restore-dist.tmp").exists());
}

#[tokio::test]
async fn restore_rolls_back_the_binary_when_the_database_commit_fails() {
    // GIVEN a paired backup and sentinel destinations, with the
    // destination database path replaced by a directory so the
    // commit rename onto it deterministically fails (EISDIR)
    // after the binary commit has already happened. The database
    // aside is therefore a copied directory tree, so rolling the
    // database back fails too and must be surfaced, not swallowed.
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(
        destination
            .override_binary_path
            .parent()
            .expect("binary parent"),
    )
    .expect("binary parent dir");
    std::fs::write(&destination.override_binary_path, b"sentinel binary").expect("sentinel");
    std::fs::create_dir_all(&destination.override_dist_path).expect("sentinel dist dir");
    std::fs::write(
        destination.override_dist_path.join("index.html"),
        b"sentinel dist",
    )
    .expect("sentinel dist");
    std::fs::remove_file(&destination.database_path).expect("remove db file");
    std::fs::create_dir(&destination.database_path).expect("database path as directory");

    // WHEN restore runs THEN the commit fails at the database, the
    // already-committed binary is still rolled back to its sentinel
    // (rollback continues past the database step), the untouched
    // dist keeps its sentinel content, no dist temp tree survives,
    // and the combined error preserves every aside copy
    let result = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await;

    let error = result.expect_err("restore must fail");
    assert!(matches!(error, BackupError::Io { .. }));
    assert!(error.to_string().contains("rollback failed"));
    assert_eq!(
        std::fs::read(&destination.override_binary_path).expect("binary"),
        b"sentinel binary"
    );
    assert_eq!(
        std::fs::read(destination.override_dist_path.join("index.html")).expect("dist"),
        b"sentinel dist"
    );
    assert!(
        !destination
            .override_dist_path
            .with_file_name(".restore-dist.tmp")
            .exists()
    );
    assert!(
        destination
            .override_binary_path
            .with_file_name(".restore-binary.old")
            .is_file()
    );
    assert!(
        destination
            .database_path
            .with_file_name(".restore-db.old")
            .is_dir()
    );
    assert!(
        destination
            .override_dist_path
            .with_file_name(".restore-dist.old")
            .is_dir()
    );
}

#[tokio::test]
async fn restore_preserves_asides_when_rollback_itself_fails() {
    // GIVEN a paired backup whose binary destination is a
    // directory: staging copies it aside as a tree, the commit
    // rename of the staged binary file onto it fails, and rolling
    // back from the copied-aside tree fails the same way
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(&destination.override_binary_path).expect("binary dest as dir");
    std::fs::create_dir_all(&destination.override_dist_path).expect("sentinel dist dir");
    std::fs::write(
        destination.override_dist_path.join("index.html"),
        b"sentinel dist",
    )
    .expect("sentinel dist");

    // WHEN restore runs THEN the combined error names the rollback
    // failure and every aside copy is preserved for recovery
    let result = restore_paired_backup(
        &layout.backup_dir(&manifest),
        &destination,
        verified_not_running_proof(),
    )
    .await;

    let error = result.expect_err("restore must fail");
    let message = error.to_string();
    assert!(matches!(error, BackupError::Io { .. }));
    assert!(message.contains("rollback failed"), "{message}");
    assert!(message.contains("preserved"), "{message}");
    assert!(
        destination
            .override_binary_path
            .with_file_name(".restore-binary.old")
            .is_dir()
    );
    assert!(
        destination
            .database_path
            .with_file_name(".restore-db.old")
            .is_file()
    );
    assert!(
        destination
            .override_dist_path
            .with_file_name(".restore-dist.old")
            .is_dir()
    );
    assert!(destination.override_binary_path.is_dir());
}
