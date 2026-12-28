use super::*;
use crate::paired_backup::BinarySource;
use tempfile::TempDir;

fn sample_journal() -> Journal {
    Journal {
        schema_version: JOURNAL_SCHEMA_VERSION,
        phase: JournalPhase::BackedUp,
        backup_id: "paired-20261221000000-26.11.3-26.12.0-abcdef".to_string(),
        safety_backup_id: None,
        backups_dir: PathBuf::from("/data/backups"),
        database_file: PathBuf::from("/data/memos_prod.db"),
        override_binary: PathBuf::from("/data/server-updater/active/memos"),
        override_dist: PathBuf::from("/data/server-updater/active/dist"),
        target_binary_path: PathBuf::from("/data/server-updater/active/memos"),
        target_tag: "26.12.0".to_string(),
        target_binary_sha256: "a".repeat(64),
        backup_binary_sha256: "b".repeat(64),
        port: 5230,
        source_repo: "memospot/memos-builds".to_string(),
        asset_name: "memos-26.12.0-linux-x86_64.tar.gz".to_string(),
        binary_source: BinarySource {
            repo: Some("memospot/memos-builds".to_string()),
            asset: Some("memos-26.11.3-linux-x86_64.tar.gz".to_string()),
        },
        origin: ActiveOrigin::Install,
        from_version: Some("26.11.3".to_string()),
    }
}

#[test]
fn journal_without_safety_backup_id_still_parses() {
    // GIVEN a journal written before manager restores existed
    // (no safety_backup_id field on disk)
    let mut value = serde_json::to_value(sample_journal()).expect("serialize sample");
    value
        .as_object_mut()
        .expect("object")
        .remove("safety_backup_id");
    let text = serde_json::to_string(&value).expect("text");

    // WHEN it is parsed THEN it reads with no safety backup
    match parse_journal(&text, Path::new("journal.json")) {
        JournalRead::Present(journal) => {
            assert_eq!(journal.safety_backup_id, None);
        }
        other => panic!("expected present journal, got {other:?}"),
    }
}

#[tokio::test]
async fn journal_round_trips_through_atomic_write_and_read() {
    // GIVEN an empty data directory
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    let journal = sample_journal();

    // WHEN the journal is written and read back
    // THEN the whole value matches
    write_journal(&paths, &journal)
        .await
        .expect("write journal");
    match read_journal(&paths).await {
        JournalRead::Present(read) => assert_eq!(*read, journal),
        other => panic!("expected present journal, got {other:?}"),
    }

    // AND deleting it makes the next read report missing
    delete_journal(&paths).await.expect("delete journal");
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    delete_journal(&paths).await.expect("delete is idempotent");
}

#[tokio::test]
async fn corrupt_journal_reads_as_corrupt() {
    // GIVEN a journal file with torn content
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    tokio::fs::create_dir_all(&paths.root)
        .await
        .expect("root dir");
    tokio::fs::write(&paths.journal_file, "{not json")
        .await
        .expect("corrupt fixture");

    // WHEN read THEN corrupt is reported without a panic
    match read_journal(&paths).await {
        JournalRead::Corrupt { path, .. } => assert_eq!(path, paths.journal_file),
        other => panic!("expected corrupt journal, got {other:?}"),
    }

    // AND removing the torn file reads back as missing
    tokio::fs::remove_file(&paths.journal_file)
        .await
        .expect("remove corrupt journal");
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn active_record_round_trips_and_missing_reads_none() {
    // GIVEN a data directory without an active record
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    assert_eq!(read_active_record(&paths).await, None);

    // WHEN a record is written THEN it reads back whole, and a
    // rewrite replaces it atomically
    let record = ActiveRecord {
        tag: "26.12.0".to_string(),
        source_repo: "memospot/memos-builds".to_string(),
        asset_name: "memos-26.12.0-linux-x86_64.tar.gz".to_string(),
        binary_sha256: "a".repeat(64),
        installed_at: "2026-12-21T00:00:00Z".to_string(),
        origin: ActiveOrigin::Install,
    };
    write_active_record(&paths, &record)
        .await
        .expect("write record");
    assert_eq!(read_active_record(&paths).await, Some(record.clone()));

    let rolled_back = ActiveRecord {
        origin: ActiveOrigin::PairedRollback,
        ..record
    };
    write_active_record(&paths, &rolled_back)
        .await
        .expect("rewrite record");
    assert_eq!(read_active_record(&paths).await, Some(rolled_back));
}

#[test]
fn auto_clear_requires_backed_up_phase_and_backup_hash() {
    // GIVEN a backed-up journal
    let journal = sample_journal();

    // WHEN the override is absent or hashes to the backup THEN
    // auto-clear is eligible (pre-swap crash)
    assert!(auto_clear_eligible(&journal, None));
    assert!(auto_clear_eligible(
        &journal,
        Some(&journal.backup_binary_sha256)
    ));

    // AND the target hash or any other content is not
    assert!(!auto_clear_eligible(
        &journal,
        Some(&journal.target_binary_sha256)
    ));
    assert!(!auto_clear_eligible(&journal, Some(&"c".repeat(64))));

    // AND later phases never auto-clear, whatever the hash
    for phase in [JournalPhase::Swapped, JournalPhase::RollingBack] {
        let mut advanced = journal.clone();
        advanced.phase = phase;
        assert!(!auto_clear_eligible(&advanced, None));
        assert!(!auto_clear_eligible(
            &advanced,
            Some(&advanced.backup_binary_sha256)
        ));
    }
}

#[tokio::test]
async fn journal_rename_failure_removes_temp_file() {
    // GIVEN the journal destination occupied by a directory, so
    // the atomic rename onto it must fail
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    tokio::fs::create_dir_all(&paths.journal_file)
        .await
        .expect("journal path as directory");

    // WHEN the journal write runs THEN it errors and strands no
    // temp file in the updater root
    assert!(write_journal(&paths, &sample_journal()).await.is_err());
    let leftovers: Vec<_> = std::fs::read_dir(&paths.root)
        .expect("root dir")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "temp leftovers: {leftovers:?}");
}

#[tokio::test]
async fn sweep_staging_removes_stale_directories() {
    // GIVEN two stale staging directories and one file
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    for name in ["one", "two"] {
        let staging = paths.staging_dir.join(name);
        tokio::fs::create_dir_all(&staging)
            .await
            .expect("staging dir");
        tokio::fs::write(staging.join("asset.bin"), b"x")
            .await
            .expect("staging file");
    }

    // WHEN swept THEN the staging root is empty
    assert_eq!(sweep_staging(&paths).await, 2);
    assert_eq!(sweep_staging(&paths).await, 0);
}

#[tokio::test]
async fn sweep_adopt_asides_removes_only_stranded_aside_trees() {
    // GIVEN a stranded adopt aside copy beside the live
    // active tree and the journal file
    let dir = TempDir::new().expect("tempdir");
    let paths = updater_paths(dir.path());
    let aside = paths.root.join(".active.old-1234abcd");
    tokio::fs::create_dir_all(&aside).await.expect("aside dir");
    tokio::fs::write(aside.join("memos"), b"old")
        .await
        .expect("aside file");
    tokio::fs::create_dir_all(&paths.active_dir)
        .await
        .expect("active dir");
    tokio::fs::write(paths.journal_file.clone(), b"{}")
        .await
        .expect("journal file");

    // WHEN swept THEN only the aside copy is removed, so disk
    // stranded by a failed best-effort delete never accumulates
    // while live updater state stays untouched
    assert_eq!(sweep_adopt_asides(&paths).await, 1);
    assert!(!aside.exists());
    assert!(paths.active_dir.exists());
    assert!(paths.journal_file.exists());
}
