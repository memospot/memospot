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
async fn recover_restores_the_swapped_pair_and_restarts() {
    // GIVEN a crashed post-swap install awaiting recovery
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, journal) = swapped_fixture(&dir).await;
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let db_path = state
        .runtime_snapshot()
        .paths
        .memospot_data
        .join("memos_prod.db");

    // WHEN the banner retry runs THEN the pair is restored,
    // serving, and the journal and flag are cleared (the stale
    // spawn failure startup recorded must not poison the gate)
    state
        .server_status
        .record_spawn_failure(crate::runtime_config::ServerSpawnFailure {
            path: "stale".to_string(),
            error: "stale failure".to_string(),
        });
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    assert_eq!(state.server_status.spawn_failure(), None);

    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some("26.11.3"));
    assert!(!state.is_server_recovery_required());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        b"fake"
    );
    let backups = backups_dir_for(&state, &state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("listings");
    let manifest = crate::paired_backup::read_paired_manifest(&listings[0].dir)
        .await
        .expect("manifest");
    assert_eq!(
        hash_file(&db_path).await.expect("db hash"),
        manifest.database.expect("db record").sha256
    );
    assert_eq!(journal.backup_id, manifest.backup_id);
}

#[tokio::test]
async fn failed_recovery_start_reraises_recovery_for_the_banner_retry() {
    // GIVEN a swapped journal whose restored server fails its gate
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, _journal) = swapped_fixture(&dir).await;
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![
        Err(crate::readiness::ReadyError::NotReady),
        Ok("26.11.3".to_string()),
    ]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the recovery retry runs THEN it fails loudly, raises
    // recovery-required again, and records the real failure
    // (not the stale startup journal message)
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(state.is_server_recovery_required());
    let failure = state
        .server_status
        .spawn_failure()
        .expect("spawn failure recorded");
    assert!(
        failure.error.contains("did not start"),
        "failure: {}",
        failure.error
    );

    // AND a second retry (journal gone, latest-backup path)
    // succeeds and clears the flag
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert!(!state.is_server_recovery_required());
    assert_eq!(state.server_status.spawn_failure(), None);
}

#[tokio::test]
async fn unverifiable_latest_backup_refuses_without_binding_a_journal() {
    // GIVEN a recovery-required state with no readable journal
    // and the only backup's database artifact no longer verifies
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    delete_journal(&paths).await.expect("delete journal");
    let _ = std::fs::remove_file(&harness_.pid_file);
    let backups_dir = backups_dir_for(&state, &state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups_dir).expect("listings");
    let backup_db = listings[0].dir.join("memos_prod.db");
    let pristine = tokio::fs::read(&backup_db).await.expect("backup db");
    let mut corrupted = pristine.clone();
    corrupted.push(0xFF);
    tokio::fs::write(&backup_db, &corrupted)
        .await
        .expect("corrupt backup db");
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs THEN it refuses before binding
    // any journal: binding this pair would route every retry
    // through the journal-bound path and wedge on the same
    // broken artifacts
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(
        session
            .error
            .as_ref()
            .expect("error")
            .contains("verified artifacts"),
        "session: {session:?}"
    );
    assert!(session.log_lines.iter().any(|line| {
        line.contains(&listings[0].backup_id) && line.contains("failed verification")
    }));
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert!(state.is_server_recovery_required());

    // AND once the artifact verifies again the same retry path
    // proceeds (nothing was bound, so nothing is wedged)
    tokio::fs::write(&backup_db, &pristine)
        .await
        .expect("repair backup db");
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert!(!state.is_server_recovery_required());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn latest_recovery_skips_the_unverifiable_newest_backup() {
    // GIVEN two paired backups, the newest with a database
    // artifact that no longer verifies, and no readable journal
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, journal) = swapped_fixture(&dir).await;
    let runtime = state.runtime_snapshot();
    let db_path = runtime.paths.memospot_data.join("memos_prod.db");
    let backups_dir = backups_dir_for(&state, &runtime.paths.memospot_data);
    let working = dir.path().join("working-newest");
    std::fs::create_dir_all(working.join("dist")).expect("working dist");
    std::fs::write(working.join("dist").join("index.html"), b"newest-ui")
        .expect("dist fixture");
    let newest = crate::paired_backup::create_paired_backup(&CreatePairedBackup {
        backups_dir: backups_dir.clone(),
        database_path: db_path.clone(),
        binary_path: runtime.paths.memos_bin.clone(),
        dist_source: Some(working),
        mode: "prod".to_string(),
        from_version: Some("99.0.0".to_string()),
        to_version: Some("99.0.1".to_string()),
        binary_origin: BinaryOrigin::Bundled,
        binary_source: BinarySource::default(),
    })
    .await
    .expect("newest paired backup");
    let listings = list_paired_backups(&backups_dir).expect("listings");
    assert_eq!(listings[0].backup_id, newest.backup_id);
    let paths = updater_paths(&runtime.paths.memospot_data);
    delete_journal(&paths).await.expect("delete journal");
    let _ = std::fs::remove_file(&harness_.pid_file);
    let newest_db = listings[0].dir.join("memos_prod.db");
    let mut corrupted = tokio::fs::read(&newest_db).await.expect("newest db");
    corrupted.push(0xFF);
    tokio::fs::write(&newest_db, &corrupted)
        .await
        .expect("corrupt newest db");
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs THEN the older verifiable pair
    // is restored and serving, with the skip named in the log
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(
        session.result_backup_id.as_deref(),
        Some(journal.backup_id.as_str())
    );
    assert!(
        session
            .log_lines
            .iter()
            .any(|line| line.contains(&newest.backup_id))
    );
    assert!(!state.is_server_recovery_required());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}
