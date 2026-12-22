use super::super::*;
use crate::managed_server::{ProcessIdentity, TerminationOutcome};
use crate::paired_backup::{
    BinaryOrigin, BinarySource, CreatePairedBackup, hash_file, list_paired_backups,
};
use crate::server_updater::journal::{JournalPhase, JournalRead};
use crate::server_updater::session::OperationPhase;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, db_path_of, fixed_probe, linux_release, make_executable,
    mock_app, test_ports, updater_state, write_database,
};
use sea_orm::ConnectionTrait;
use std::sync::Arc;
use tempfile::TempDir;

use super::support::swapped_fixture;

#[tokio::test]
async fn manual_rollback_binds_to_the_confirmed_backup() {
    // GIVEN a paired backup and post-backup database writes
    let dir = TempDir::new().expect("tempdir");
    let (mut state, _harness_, journal) = swapped_fixture(&dir).await;
    // A manual rollback starts clean: no journal, no flag; the
    // swapped-in override from the fixture is replaced by the
    // restore, and the flag is cleared like a settled crash.
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    delete_journal(&paths).await.expect("delete journal");
    state = {
        let fresh = state.clone();
        fresh.set_server_recovery_required(false);
        fresh
    };
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);
    let db_path = state
        .runtime_snapshot()
        .paths
        .memospot_data
        .join("memos_prod.db");

    // WHEN the confirmed id is stale THEN rollback refuses
    // before stopping anything
    run_manual_rollback(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        "bogus-backup",
    )
    .await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(session.error.expect("error").contains("changed"));

    // AND with the confirmed id THEN the pair restores
    run_manual_rollback(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        &journal.backup_id,
    )
    .await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::RolledBack);
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    let backups = backups_dir_for(&state, &state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("listings");
    let manifest = crate::paired_backup::read_paired_manifest(&listings[0].dir)
        .await
        .expect("manifest");
    assert_eq!(
        hash_file(&db_path).await.expect("db hash"),
        manifest.database.expect("db record").sha256
    );
}

#[tokio::test]
async fn manual_rollback_refuses_an_unverifiable_pair_before_stopping() {
    // GIVEN a paired backup whose database artifact no longer
    // verifies, with no journal and no recovery-required block
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    delete_journal(&paths).await.expect("delete journal");
    state.set_server_recovery_required(false);
    let backups_dir = backups_dir_for(&state, &state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups_dir).expect("listings");
    let backup_db = listings[0].dir.join("memos_prod.db");
    let mut corrupted = tokio::fs::read(&backup_db).await.expect("backup db");
    corrupted.push(0xFF);
    tokio::fs::write(&backup_db, &corrupted)
        .await
        .expect("corrupt backup db");
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the confirmed rollback runs THEN it refuses before
    // writing a journal or stopping anything: the swapped-in
    // binary and the (clear) recovery flag are untouched
    run_manual_rollback(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        &journal.backup_id,
    )
    .await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(
        session
            .error
            .expect("error")
            .contains("failed verification")
    );
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert!(!state.is_server_recovery_required());
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("active binary"),
        b"new binary"
    );
}
