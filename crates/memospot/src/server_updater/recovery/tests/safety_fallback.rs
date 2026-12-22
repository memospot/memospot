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

async fn insert_memo_row(db: &std::path::Path, body: &str) {
    let conn = crate::sqlite::get_database_connection(db)
        .await
        .expect("connect");
    conn.execute_unprepared("PRAGMA journal_mode=WAL;")
        .await
        .expect("wal mode");
    conn.execute_unprepared(&format!("INSERT INTO memo (body) VALUES ('{body}');"))
        .await
        .expect("insert");
    conn.close().await.expect("close");
}

/// A manager-style rolling_back journal naming a target pair
/// plus its safety pair, over distinct database contents.
async fn safety_fallback_fixture(
    dir: &TempDir,
) -> (
    AppState,
    crate::managed_server::test_support::Harness,
    crate::paired_backup::PairedBackupManifest,
    crate::paired_backup::PairedBackupManifest,
) {
    let (state, harness_) = updater_state(dir, false);
    make_executable(&state.runtime_snapshot().paths.memos_bin);
    state.server_status.record_version("26.11.3".to_string());
    write_database(&db_path_of(&state)).await;
    let data_dir = state.runtime_snapshot().paths.memospot_data.clone();
    std::fs::create_dir_all(data_dir.join("dist")).expect("dist dir");
    std::fs::write(data_dir.join("dist").join("index.html"), b"old-ui").expect("dist fixture");
    let paths = updater_paths(&data_dir);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"fake").expect("override binary");
    make_executable(&paths.active_binary);

    let backups_dir = backups_dir_for(&state, &data_dir);
    let make_backup = |version: &str, bytes: &[u8]| {
        let binary_path = dir.path().join(format!("bin-{version}"));
        std::fs::write(&binary_path, bytes).expect("backup binary source");
        make_executable(&binary_path);
        crate::paired_backup::CreatePairedBackup {
            backups_dir: backups_dir.clone(),
            database_path: db_path_of(&state),
            binary_path,
            dist_source: Some(data_dir.clone()),
            mode: "prod".to_string(),
            from_version: Some(version.to_string()),
            to_version: Some(version.to_string()),
            binary_origin: BinaryOrigin::Override,
            binary_source: BinarySource::default(),
        }
    };
    insert_memo_row(&db_path_of(&state), "target-row").await;
    let target =
        crate::paired_backup::create_paired_backup(&make_backup("26.11.2", b"target-binary"))
            .await
            .expect("target backup");
    insert_memo_row(&db_path_of(&state), "safety-row").await;
    let safety =
        crate::paired_backup::create_paired_backup(&make_backup("26.11.3", b"safety-binary"))
            .await
            .expect("safety backup");

    let mut journal = crate::server_updater::journal::rolling_back_journal(
        &target,
        &backups_dir,
        &paths,
        5230,
        Some("26.11.3".to_string()),
    );
    journal.safety_backup_id = Some(safety.backup_id.clone());
    journal.database_file = db_path_of(&state);
    crate::server_updater::journal::write_journal(&paths, &journal)
        .await
        .expect("write journal");
    state.set_server_recovery_required(true);
    (state, harness_, target, safety)
}

fn tamper_pair_binary(state: &AppState, manifest: &crate::paired_backup::PairedBackupManifest) {
    let backups_dir = backups_dir_for(state, &state.runtime_snapshot().paths.memospot_data);
    let binary = backups_dir
        .join("paired")
        .join(&manifest.backup_id)
        .join(&manifest.binary.file_name);
    std::fs::write(&binary, b"tampered").expect("tamper binary");
}

fn pair_db_bytes(
    state: &AppState,
    manifest: &crate::paired_backup::PairedBackupManifest,
) -> Vec<u8> {
    let backups_dir = backups_dir_for(state, &state.runtime_snapshot().paths.memospot_data);
    let database = manifest.database.as_ref().expect("database record");
    std::fs::read(
        backups_dir
            .join("paired")
            .join(&manifest.backup_id)
            .join(&database.file_name),
    )
    .expect("backup db")
}

#[tokio::test]
async fn recovery_falls_back_to_safety_when_target_is_unusable() {
    // GIVEN a crashed manager restore whose target pair no
    // longer verifies, with a usable safety pair journaled
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, target, safety) = safety_fallback_fixture(&dir).await;
    tamper_pair_binary(&state, &target);
    let safety_db = pair_db_bytes(&state, &safety);
    let app = mock_app(state.clone());
    let ports = test_ports(
        Arc::new(FakeGitHub::new(
            linux_release("26.12.0", "x", 0),
            Vec::new(),
        )),
        Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())])),
        Arc::new(fixed_probe(5230)),
    );

    // WHEN recovery runs THEN the safety pair is restored and
    // serving, and recovery-required clears
    let session = state.server_updater.clone();
    run_recover(app.handle(), &state, &session, &ports).await;

    let snapshot = session.snapshot();
    assert_eq!(
        snapshot.phase,
        OperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    assert_eq!(
        snapshot.result_backup_id.as_deref(),
        Some(safety.backup_id.as_str())
    );
    assert_eq!(std::fs::read(db_path_of(&state)).expect("db"), safety_db);
    assert!(!state.is_server_recovery_required());
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    assert!(!paths.journal_file.exists(), "journal consumed by recovery");
}

#[tokio::test]
async fn recovery_names_both_failures_when_no_pair_is_usable() {
    // GIVEN a crashed restore where target and safety both
    // fail verification
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, target, safety) = safety_fallback_fixture(&dir).await;
    tamper_pair_binary(&state, &target);
    tamper_pair_binary(&state, &safety);
    let app = mock_app(state.clone());
    let ports = test_ports(
        Arc::new(FakeGitHub::new(
            linux_release("26.12.0", "x", 0),
            Vec::new(),
        )),
        Arc::new(FakeBudgetedReady::new(vec![])),
        Arc::new(fixed_probe(5230)),
    );

    // WHEN recovery runs THEN it refuses naming both failures,
    // writes no new journal, and stays recovery-required
    let session = state.server_updater.clone();
    run_recover(app.handle(), &state, &session, &ports).await;

    let snapshot = session.snapshot();
    assert_eq!(
        snapshot.phase,
        OperationPhase::Failed,
        "snapshot: {snapshot:?}"
    );
    let error = snapshot.error.expect("error");
    assert!(error.contains(&target.backup_id), "error: {error}");
    assert!(error.contains(&safety.backup_id), "error: {error}");
    assert!(state.is_server_recovery_required());
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    assert!(
        matches!(read_journal(&paths).await, JournalRead::Present(_)),
        "journal retained for a retry after repair"
    );
}
