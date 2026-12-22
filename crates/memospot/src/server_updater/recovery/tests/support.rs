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

pub(super) fn identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time: Some(1_700_000_000),
    }
}

pub(super) async fn proof_fixture(
    dir: &TempDir,
    ping_answer: bool,
    with_pid_record: bool,
) -> (AppState, crate::managed_server::test_support::Harness) {
    let (state, harness_) = updater_state(dir, ping_answer);
    if !with_pid_record {
        let _ = std::fs::remove_file(&harness_.pid_file);
    }
    (state, harness_)
}

/// A real paired backup plus a swapped journal over the fixture
/// state, with the database mutated after the backup.
pub(super) async fn swapped_fixture(
    dir: &TempDir,
) -> (
    AppState,
    crate::managed_server::test_support::Harness,
    Journal,
) {
    let (state, harness_) = updater_state(dir, false);
    make_executable(&state.runtime_snapshot().paths.memos_bin);
    let runtime = state.runtime_snapshot();
    // The path resolve_runtime produces for the fixture config
    // (default data dir + prod mode), which drift checks against.
    let db_path = runtime.paths.memospot_data.join("memos_prod.db");
    write_database(&db_path).await;

    let working = dir.path().join("working");
    std::fs::create_dir_all(working.join("dist")).expect("working dist");
    std::fs::write(working.join("dist").join("index.html"), b"old-ui").expect("dist fixture");

    let backups_dir = backups_dir_for(&state, &runtime.paths.memospot_data);
    let manifest = crate::paired_backup::create_paired_backup(&CreatePairedBackup {
        backups_dir: backups_dir.clone(),
        database_path: db_path.clone(),
        binary_path: runtime.paths.memos_bin.clone(),
        dist_source: Some(working),
        mode: "prod".to_string(),
        from_version: Some("26.11.3".to_string()),
        to_version: Some("26.12.0".to_string()),
        binary_origin: BinaryOrigin::Bundled,
        binary_source: BinarySource::default(),
    })
    .await
    .expect("paired backup");

    // Post-backup database writes the new server made.
    let conn = crate::sqlite::get_database_connection(&db_path)
        .await
        .expect("connect");
    conn.execute_unprepared("INSERT INTO memo (body) VALUES ('post-update');")
        .await
        .expect("insert");
    conn.close().await.expect("close");

    let paths = updater_paths(&runtime.paths.memospot_data);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"new binary").expect("swapped binary");
    make_executable(&paths.active_binary);

    let journal = Journal {
        schema_version: crate::server_updater::journal::JOURNAL_SCHEMA_VERSION,
        phase: JournalPhase::Swapped,
        backup_id: manifest.backup_id.clone(),
        safety_backup_id: None,
        backups_dir: backups_dir.clone(),
        database_file: db_path,
        override_binary: paths.active_binary.clone(),
        override_dist: paths.active_dist.clone(),
        target_tag: "26.12.0".to_string(),
        target_binary_sha256: "a".repeat(64),
        backup_binary_sha256: manifest.binary.sha256.clone(),
        port: 5230,
        source_repo: "memospot/memos-builds".to_string(),
        asset_name: "memos-26.12.0-linux-x86_64.tar.gz".to_string(),
        binary_source: BinarySource::default(),
        origin: crate::server_updater::journal::ActiveOrigin::Install,
        from_version: Some("26.11.3".to_string()),
    };
    write_journal(&paths, &journal)
        .await
        .expect("write journal");
    state.set_server_recovery_required(true);
    (state, harness_, journal)
}
