//! Listing-level behavior: unified ordering and classification
//! over a real backups directory, and id resolution through
//! the enumeration only.

use super::*;
use crate::paired_backup::{BinaryOrigin, BinaryRecord, BinarySource, PairedBackupManifest};
use std::path::PathBuf;
use tempfile::TempDir;

fn manifest(backup_id: &str, created_at: &str) -> PairedBackupManifest {
    PairedBackupManifest {
        schema_version: 2,
        backup_id: backup_id.to_string(),
        created_at: created_at.to_string(),
        kind: "paired".to_string(),
        mode: "prod".to_string(),
        from_version: Some("1.0.0".to_string()),
        to_version: Some("1.0.0".to_string()),
        binary_origin: BinaryOrigin::Bundled,
        binary_source: BinarySource::default(),
        binary: BinaryRecord {
            file_name: "memos".to_string(),
            sha256: "0".repeat(64),
            // Decompressed size deliberately differs from the
            // stored size so the listing assertion below proves
            // the reported size is the stored (compressed) one.
            size: 9,
            stored_size: 5,
        },
        database: None,
        dist: None,
        source_db_path: PathBuf::from("/data/memos_prod.db"),
        source_dist_path: None,
    }
}

#[tokio::test]
async fn unified_listing_orders_and_classifies_entries() {
    // GIVEN a restorable paired backup (2025), a corrupt paired
    // directory stamped 2026-01-01, and an unreadable
    // pre-migration archive stamped 2026-01-02
    let dir = TempDir::new().expect("tempdir");
    let backups_dir = dir.path().join("backups");
    let paired_root = backups_dir.join("paired");
    let good_id = "paired-20250101000000-1.0-1.0-abcdef";
    let good_dir = paired_root.join(good_id);
    std::fs::create_dir_all(&good_dir).expect("good dir");
    std::fs::write(good_dir.join("memos.zst.zip"), b"12345").expect("binary archive");
    std::fs::write(
        good_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest(good_id, "2025-01-01T00:00:00Z"))
            .expect("manifest json"),
    )
    .expect("manifest");
    let corrupt_id = "paired-20260101000000-1.0-1.0-abcdef";
    std::fs::create_dir_all(paired_root.join(corrupt_id)).expect("corrupt dir");
    std::fs::write(
        backups_dir.join("db-20260102-000000-pre-migration.zst.zip"),
        b"not a zip",
    )
    .expect("garbage zip");

    // WHEN the unified list is built THEN entries sort newest
    // first by embedded timestamp, the corrupt entry surfaces
    // with a stamp label and directory size, and the journal
    // reference flags only the named backup
    let listed = list_backups_unified(
        &backups_dir,
        &[(good_id.to_string(), Some("safety-x".to_string()))],
    )
    .await
    .expect("list");

    let ids: Vec<&str> = listed.iter().map(|entry| entry.entry.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "db-20260102-000000-pre-migration.zst.zip",
            corrupt_id,
            good_id
        ]
    );

    let corrupt = resolve_listed(&listed, corrupt_id).expect("corrupt listed");
    assert_eq!(corrupt.entry.kind, BackupKind::Corrupt);
    assert!(!corrupt.entry.restorable);
    assert_eq!(corrupt.entry.created_label, "2026-01-01 00:00:00");
    assert!(corrupt.entry.total_size.is_some());

    let good = resolve_listed(&listed, good_id).expect("good listed");
    assert_eq!(good.entry.kind, BackupKind::Paired);
    assert!(good.entry.restorable);
    assert!(good.entry.journal_referenced);
    assert!(good.entry.binary_present);
    assert_eq!(good.entry.total_size, Some(5));

    let zip = resolve_listed(&listed, "db-20260102-000000-pre-migration.zst.zip")
        .expect("zip listed");
    assert_eq!(zip.entry.kind, BackupKind::PreMigration);
    assert!(!zip.entry.restorable);
    assert_eq!(zip.entry.created_label, "2026-01-02 00:00:00");
    assert!(!zip.entry.journal_referenced);
}

#[cfg(unix)]
#[tokio::test]
async fn listing_symlink_cycle_neither_hangs_nor_counts_the_link() {
    // GIVEN a corrupt paired entry containing a symlink back
    // to the backups root (a cycle) plus one real file
    let dir = TempDir::new().expect("tempdir");
    let backups_dir = dir.path().join("backups");
    let corrupt_dir = backups_dir.join("paired").join("paired-corrupt-cycle");
    std::fs::create_dir_all(&corrupt_dir).expect("corrupt dir");
    std::fs::write(corrupt_dir.join("real.bin"), b"12345").expect("real file");
    std::os::unix::fs::symlink(&backups_dir, corrupt_dir.join("loop")).expect("symlink cycle");

    // WHEN the unified list is built THEN it terminates with
    // only the real file counted
    let listed = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        list_backups_unified(&backups_dir, &[]),
    )
    .await
    .expect("listing terminates")
    .expect("list");
    let corrupt = resolve_listed(&listed, "paired-corrupt-cycle").expect("corrupt listed");
    assert_eq!(corrupt.entry.total_size, Some(5));
}

#[tokio::test]
async fn listing_missing_backups_directory_is_empty() {
    // GIVEN a backups directory that does not exist yet
    let dir = TempDir::new().expect("tempdir");

    // WHEN the unified list is built THEN it is empty, not an error
    let listed = list_backups_unified(&dir.path().join("missing"), &[])
        .await
        .expect("list");
    assert!(listed.is_empty());
}

#[test]
fn resolve_listed_rejects_path_components() {
    // GIVEN a listing holding one entry
    let bogus = PathBuf::from("/backups/paired-x");
    let listed = vec![ListedBackup {
        entry: BackupEntry {
            id: "paired-x".to_string(),
            kind: BackupKind::Paired,
            created_label: String::new(),
            from_version: None,
            to_version: None,
            mode: None,
            total_size: None,
            binary_present: true,
            database_present: None,
            dist_present: None,
            restorable: true,
            unrestorable_reason: None,
            database_file_name: None,
            journal_referenced: false,
        },
        path: bogus,
        manifest: None,
        sort_key: 0,
    }];

    // WHEN ids with separators or traversal are resolved THEN
    // none of them reach a path
    for id in ["", ".", "..", "../paired-x", "a/b", "a\\b", "/abs/path"] {
        assert!(resolve_listed(&listed, id).is_none(), "id {id:?}");
    }
    assert!(resolve_listed(&listed, "paired-x").is_some());
}
