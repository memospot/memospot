//! Enumeration classification and pre-migration database
//! archive reading, integrity, and installation.

use super::super::*;
use super::support::{layout, verified_not_running_proof, write_database};
use std::path::Path;
use tempfile::TempDir;

#[tokio::test]
async fn enumeration_surfaces_corrupt_and_unsupported_entries() {
    // GIVEN one restorable paired backup, a manifest-less
    // directory, a `.tmp-` temporary, and a newer-schema dir
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("create paired backup");
    let paired_root = layout.backups_dir.join("paired");
    std::fs::create_dir_all(paired_root.join("paired-corrupt-no-manifest"))
        .expect("corrupt dir");
    std::fs::create_dir_all(paired_root.join(".tmp-paired-incomplete")).expect("tmp dir");
    let future_dir = paired_root.join("paired-future-schema");
    std::fs::create_dir_all(&future_dir).expect("future dir");
    std::fs::write(
        future_dir.join("manifest.json"),
        r#"{"schema_version": 99, "backup_id": "paired-future-schema", "created_at": "2099-01-01T00:00:00Z", "from_version": "1.0.0"}"#,
    )
    .expect("future manifest");

    // WHEN every entry is enumerated THEN corrupt and
    // unsupported directories surface with reasons, the
    // temporary stays invisible, and the restorable entry
    // carries manifest detail
    let entries = list_all_paired_entries(&layout.backups_dir).expect("enumerate");
    let by_name: std::collections::HashMap<&str, &PairedEntry> = entries
        .iter()
        .map(|entry| (entry.dir_name.as_str(), entry))
        .collect();
    assert_eq!(by_name.len(), 3, "entries: {entries:?}");
    let restorable = &by_name[manifest.backup_id.as_str()];
    assert!(matches!(
        restorable.status,
        PairedEntryStatus::Restorable(_)
    ));
    assert_eq!(restorable.mode.as_deref(), Some("prod"));
    assert!(restorable.total_size.is_some_and(|size| size > 0));
    assert!(restorable.binary_present);
    assert_eq!(restorable.database_present, Some(true));
    assert_eq!(restorable.dist_present, Some(true));

    let corrupt = &by_name["paired-corrupt-no-manifest"];
    match &corrupt.status {
        PairedEntryStatus::Corrupt { reason } => {
            assert!(reason.contains("manifest"), "reason: {reason}");
        }
        other => panic!("expected corrupt, got {other:?}"),
    }

    let future = &by_name["paired-future-schema"];
    assert_eq!(
        future.status,
        PairedEntryStatus::UnsupportedSchema { found: 99 }
    );

    // AND the delivered listing still hides the corrupt entry
    // while reporting the newer schema as unrestorable
    let listings = list_paired_backups(&layout.backups_dir).expect("listings");
    assert_eq!(listings.len(), 2, "listings: {listings:?}");
    assert!(listings.iter().all(|listing| listing.dir != corrupt.dir));
    let future_listing = listings
        .iter()
        .find(|listing| listing.schema_version == 99)
        .expect("future listing");
    assert!(!future_listing.restorable);
}

async fn write_pre_migration_zip(
    dir: &TempDir,
    entries: &[(&str, &[u8])],
) -> std::path::PathBuf {
    let bytes = crate::server_updater::test_support::zip_bytes(dir, entries)
        .await
        .expect("zip fixture");
    let path = dir.path().join("db-20260101-000000-pre-migration.zst.zip");
    std::fs::write(&path, bytes).expect("write zip");
    path
}

#[tokio::test]
async fn sweep_removes_only_incomplete_temporaries() {
    // GIVEN interrupted-creation leftovers beside a real backup
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("create paired backup");
    let tmp_file = layout
        .backups_dir
        .join(".tmp-db-20260101-000000-pre-migration.zst.zip");
    std::fs::write(&tmp_file, b"partial").expect("tmp zip");
    let tmp_dir = layout
        .backups_dir
        .join("paired")
        .join(".tmp-paired-incomplete");
    std::fs::create_dir_all(&tmp_dir).expect("tmp dir");
    std::fs::write(tmp_dir.join("manifest.json"), b"{}").expect("tmp manifest");
    // An unrelated tool's `.tmp-` file sharing the directory
    // must survive: only this app's own temp shapes are swept.
    let foreign = layout.backups_dir.join(".tmp-notes.txt");
    std::fs::write(&foreign, b"keep me").expect("foreign tmp");

    // WHEN temporaries are swept THEN both leftovers are gone
    // and the completed backup is untouched
    let removed = sweep_backup_temporaries(&layout.backups_dir).await;
    assert_eq!(removed, 2);
    assert!(!tmp_file.exists());
    assert!(!tmp_dir.exists());
    assert!(foreign.exists(), "foreign .tmp- files are never swept");
    assert!(layout.backup_dir(&manifest).exists());
}

#[tokio::test]
async fn entry_set_validation_rejects_mismatched_and_extra_entries() {
    // GIVEN archives whose entries are not one same-stem set
    let dir = TempDir::new().expect("tempdir");

    // WHEN the WAL stem differs from the database stem THEN
    // verification refuses before anything is extracted
    let mismatched = write_pre_migration_zip(
        &dir,
        &[
            ("memos_prod.db", b"db-bytes"),
            ("memos_demo.db-wal", b"wal-bytes"),
        ],
    )
    .await;
    assert!(verify_database_backup(&mismatched).await.is_err());

    // AND an unrelated extra entry refuses as well
    let extra = write_pre_migration_zip(
        &dir,
        &[("memos_prod.db", b"db-bytes"), ("notes.txt", b"text")],
    )
    .await;
    assert!(verify_database_backup(&extra).await.is_err());

    // AND a valid same-stem set verifies with its inventory
    let valid = write_pre_migration_zip(
        &dir,
        &[
            ("memos_prod.db", b"db-bytes"),
            ("memos_prod.db-wal", b"wal-bytes"),
            ("memos_prod.db-shm", b"shm-bytes"),
        ],
    )
    .await;
    let set = verify_database_backup(&valid).await.expect("verify");
    assert_eq!(
        set,
        DatabaseArchiveSet {
            db_file_name: "memos_prod.db".to_string(),
            stem: "memos_prod".to_string(),
            has_wal: true,
            has_shm: true,
        }
    );
}

#[tokio::test]
async fn integrity_check_passes_a_real_database_and_rejects_garbage() {
    // GIVEN a real WAL-mode database zipped database-only
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    let db_path = data_dir.join("memos_prod.db");
    write_database(&db_path).await;
    for sibling in ["memos_prod.db-wal", "memos_prod.db-shm"] {
        let _ = std::fs::remove_file(data_dir.join(sibling));
    }
    let backups_dir = dir.path().join("backups");
    let zip_path = create_database_backup(
        &backups_dir,
        &db_path,
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");

    // WHEN the extracted set is integrity-checked THEN the
    // real database passes
    let staging = dir.path().join("staging");
    let extracted = extract_database_backup(&zip_path, &staging)
        .await
        .expect("extract");
    check_database_integrity(&extracted)
        .await
        .expect("real database passes integrity_check");

    // AND a zero-byte main file never passes as a database
    let garbage_dir = TempDir::new().expect("tempdir");
    let garbage_zip = write_pre_migration_zip(&garbage_dir, &[("memos_prod.db", b"")]).await;
    let garbage_staging = garbage_dir.path().join("staging");
    let garbage = extract_database_backup(&garbage_zip, &garbage_staging)
        .await
        .expect("extract garbage");
    assert!(check_database_integrity(&garbage).await.is_err());
}

#[tokio::test]
async fn install_places_db_and_wal_and_discards_shm() {
    // GIVEN an extracted backup set and a destination holding
    // current db/wal/shm files
    let dir = TempDir::new().expect("tempdir");
    let zip_path = write_pre_migration_zip(
        &dir,
        &[
            ("memos_prod.db", b"new-db"),
            ("memos_prod.db-wal", b"new-wal"),
            ("memos_prod.db-shm", b"new-shm"),
        ],
    )
    .await;
    let extracted = extract_database_backup(&zip_path, &dir.path().join("staging"))
        .await
        .expect("extract");

    let dest_db = dir.path().join("memos_prod.db");
    std::fs::write(&dest_db, b"current-db").expect("current db");
    let dest_wal = Path::new(&dest_db).with_extension("db-wal");
    let dest_shm = Path::new(&dest_db).with_extension("db-shm");
    std::fs::write(&dest_wal, b"current-wal").expect("current wal");
    std::fs::write(&dest_shm, b"current-shm").expect("current shm");

    // WHEN the set installs under a stopped proof THEN the new
    // db and wal land, neither shm survives, and the extracted
    // staging files are untouched for the install source
    restore_database_backup(&extracted, &dest_db, verified_not_running_proof())
        .await
        .expect("install");
    assert_eq!(std::fs::read(&dest_db).expect("db"), b"new-db");
    assert_eq!(std::fs::read(&dest_wal).expect("wal"), b"new-wal");
    assert!(!dest_shm.exists(), "shm must be deleted, never installed");

    // AND an absent-WAL archive deletes the current WAL
    let wal_less_zip = write_pre_migration_zip(&dir, &[("memos_prod.db", b"newer-db")]).await;
    let wal_less = extract_database_backup(&wal_less_zip, &dir.path().join("staging2"))
        .await
        .expect("extract wal-less");
    restore_database_backup(&wal_less, &dest_db, verified_not_running_proof())
        .await
        .expect("install wal-less");
    assert_eq!(std::fs::read(&dest_db).expect("db"), b"newer-db");
    assert!(!dest_wal.exists(), "absent wal deletes the current wal");
}
