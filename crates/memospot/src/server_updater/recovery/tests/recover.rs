use super::super::*;
use crate::paired_backup::{
    BinaryOrigin, BinarySource, CreatePairedBackup, hash_file, list_paired_backups,
};
use crate::server_updater::journal::JournalRead;
use crate::server_updater::session::OperationPhase;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, fixed_probe, linux_release, mock_app, test_ports,
};
use std::sync::Arc;
use tempfile::TempDir;

use super::support::{identity, swapped_fixture};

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
    let backup_db = listings[0].dir.join("memos_prod.db.zst.zip");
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
    let newest_db = listings[0].dir.join("memos_prod.db.zst.zip");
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
    // is restored and serving
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(
        session.result_backup_id.as_deref(),
        Some(journal.backup_id.as_str())
    );
    // Spec: the skipped newest backup is named in the session log.
    assert!(
        session
            .log_lines
            .iter()
            .any(|line| line.contains(&newest.backup_id))
    );
    assert!(!state.is_server_recovery_required());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn recover_restores_the_pre_adopt_pair_after_a_crashed_adopt() {
    // GIVEN a crashed bundled adopt: the override tree is gone,
    // the journal names the bundled target binary it spawned,
    // and the pre-adopt paired backup still holds the pair
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, mut journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    // Seed the candidate where the bundled search looks first
    // (the fixture Memospot cwd), never ambient system paths:
    // clean CI hosts have no system Memos binary to fall back on.
    let bundled_candidate = state
        .runtime_snapshot()
        .paths
        .memospot_cwd
        .join(crate::server_updater::journal::binary_file_name());
    std::fs::create_dir_all(bundled_candidate.parent().expect("candidate dir"))
        .expect("candidate dir");
    std::fs::write(&bundled_candidate, b"bundled binary").expect("bundled candidate");
    crate::server_updater::test_support::make_executable(&bundled_candidate);
    journal.origin = crate::server_updater::journal::ActiveOrigin::Adopt;
    journal.target_tag = "26.12.0".to_string();
    journal.target_binary_path = bundled_candidate;
    write_journal(&paths, &journal)
        .await
        .expect("adopt journal");
    std::fs::remove_dir_all(&paths.active_dir).expect("override tree removed by adopt");
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs THEN the pre-adopt pair is
    // restored into the override tree and serving again, so a
    // crash after the tree removal never strands the user
    // without their previous server
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some("26.11.3"));
    assert!(!state.is_server_recovery_required());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        b"fake"
    );
}

#[tokio::test]
async fn recover_latest_backup_restores_the_pre_adopt_pair_without_a_journal() {
    // GIVEN a crashed adopt whose journal is gone: the override
    // tree was removed, the bundled candidate sits in the
    // fixture cwd search path, and only the paired backup
    // remains to restore from
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let bundled_candidate = state
        .runtime_snapshot()
        .paths
        .memospot_cwd
        .join(crate::server_updater::journal::binary_file_name());
    std::fs::create_dir_all(bundled_candidate.parent().expect("candidate dir"))
        .expect("candidate dir");
    std::fs::write(&bundled_candidate, b"bundled binary").expect("bundled candidate");
    crate::server_updater::test_support::make_executable(&bundled_candidate);
    delete_journal(&paths).await.expect("delete journal");
    std::fs::remove_dir_all(&paths.active_dir).expect("override tree removed by adopt");
    let _ = std::fs::remove_file(&harness_.pid_file);
    // Bind the snapshot to the removed active path, the shape
    // the recovery-required fallback snapshot has after a
    // crashed adopt, so the gated bundled-candidate scan branch
    // in the latest-backup proof really runs: the candidate
    // scan is scripted to find a surviving adopted server.
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = paths.active_binary.clone();
    state.rebind_runtime(runtime);
    harness_.script_scan_results(vec![vec![], vec![identity(888)]]);
    harness_.script_termination_outcome(crate::managed_server::TerminationOutcome::Exited);
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs through the latest-backup
    // path THEN the surviving adopted server is found by the
    // candidate scan and terminated, and the pre-adopt pair is
    // restored into the override tree and serving, even though
    // the adopt removed that tree before the crash
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 1);
    assert!(!state.is_server_recovery_required());
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        b"fake"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn recover_refuses_before_restore_when_the_database_is_unwritable() {
    // GIVEN a crashed install whose database file lost its
    // write permission after the backup
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let db_path = state
        .runtime_snapshot()
        .paths
        .memospot_data
        .join("memos_prod.db");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444))
            .expect("make database read-only");
    }
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs THEN it refuses as a
    // resolution failure before restoring anything: the
    // database-only drift fallback exists for missing binaries,
    // never for an unwritable database, and the swapped pair
    // stays exactly as crashed with recovery still required
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("cannot be resolved"), "{error}");
    assert!(state.is_server_recovery_required());
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("swapped binary untouched"),
        b"new binary"
    );
}

#[tokio::test]
async fn latest_recovery_never_scans_a_bound_explicit_binary_after_the_saved_path_is_cleared() {
    // GIVEN a bound runtime still naming an explicit binary
    // path while the saved configuration has it cleared (a
    // Settings save during recovery-required does not rebind),
    // no journal, and scan hits scripted for both the override
    // path and the explicit path
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let explicit = dir.path().join("explicit/memos");
    std::fs::create_dir_all(explicit.parent().expect("explicit dir")).expect("explicit dir");
    std::fs::write(&explicit, b"explicit binary").expect("explicit binary");
    crate::server_updater::test_support::make_executable(&explicit);
    delete_journal(&paths).await.expect("delete journal");
    let _ = std::fs::remove_file(&harness_.pid_file);
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = explicit.clone();
    runtime.memos.binary_path = Some(explicit.to_string_lossy().into_owned());
    state.rebind_runtime(runtime);
    harness_.script_scan_results(vec![vec![identity(999)], vec![identity(888)]]);
    harness_.script_termination_outcome(crate::managed_server::TerminationOutcome::Exited);
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the latest-backup retry runs THEN recovery succeeds
    // through the saved configuration, but the bound explicit
    // binary is never scanned or terminated: classification
    // reads the bound snapshot, not the cleared saved path
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 0);
    // AND the scans themselves prove the path selection: the
    // override path was scanned once, the explicit path never
    assert_eq!(
        harness_.state.journal_count(&format!(
            "find_by_executable:{}",
            paths.active_binary.display()
        )),
        1
    );
    assert_eq!(
        harness_
            .state
            .journal_count(&format!("find_by_executable:{}", explicit.display())),
        0
    );
}

#[tokio::test]
async fn latest_recovery_never_scans_the_bundled_candidate_for_a_remote_bound_snapshot() {
    // GIVEN a remote-bound snapshot whose resolved binary is
    // the bundled candidate in the fixture cwd, no journal,
    // and scan hits scripted for the override and candidate
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let candidate = state
        .runtime_snapshot()
        .paths
        .memospot_cwd
        .join(crate::server_updater::journal::binary_file_name());
    std::fs::create_dir_all(candidate.parent().expect("candidate dir")).expect("candidate dir");
    std::fs::write(&candidate, b"bundled binary").expect("bundled candidate");
    crate::server_updater::test_support::make_executable(&candidate);
    delete_journal(&paths).await.expect("delete journal");
    let _ = std::fs::remove_file(&harness_.pid_file);
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = candidate.clone();
    runtime.active_server.target = crate::remote::ServerTarget::Remote {
        url: "https://example.com/".to_string(),
    };
    state.rebind_runtime(runtime);
    harness_.script_scan_results(vec![vec![identity(999)], vec![identity(888)]]);
    harness_.script_termination_outcome(crate::managed_server::TerminationOutcome::Exited);
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the latest-backup retry runs THEN it succeeds via
    // the saved local configuration, but the remote-bound
    // bundled candidate is never scanned: Memospot spawned no
    // local server for a remote bound target, so a process at
    // that system path is the user's own
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 0);
    // AND the candidate path was never scanned, while the
    // override path was scanned exactly once
    assert_eq!(
        harness_
            .state
            .journal_count(&format!("find_by_executable:{}", candidate.display())),
        0
    );
    assert_eq!(
        harness_.state.journal_count(&format!(
            "find_by_executable:{}",
            paths.active_binary.display()
        )),
        1
    );
}

#[cfg(unix)]
#[tokio::test]
async fn latest_recovery_skips_the_bundled_candidate_when_resolution_fails_for_another_reason()
{
    // GIVEN the fallback-bound shape (snapshot bound to the
    // removed active path), a bundled candidate in the cwd,
    // and an unwritable database: resolution fails on
    // writability, not on a missing binary
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, _journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let candidate = state
        .runtime_snapshot()
        .paths
        .memospot_cwd
        .join(crate::server_updater::journal::binary_file_name());
    std::fs::create_dir_all(candidate.parent().expect("candidate dir")).expect("candidate dir");
    std::fs::write(&candidate, b"bundled binary").expect("bundled candidate");
    crate::server_updater::test_support::make_executable(&candidate);
    delete_journal(&paths).await.expect("delete journal");
    std::fs::remove_dir_all(&paths.active_dir).expect("override tree removed by adopt");
    let _ = std::fs::remove_file(&harness_.pid_file);
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = paths.active_binary.clone();
    state.rebind_runtime(runtime);
    let db_path = state
        .runtime_snapshot()
        .paths
        .memospot_data
        .join("memos_prod.db");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o444))
            .expect("make database read-only");
    }
    harness_.script_scan_results(vec![vec![], vec![identity(888)]]);
    harness_.script_termination_outcome(crate::managed_server::TerminationOutcome::Exited);
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the latest-backup retry runs THEN the candidate is
    // never scanned (the typed gate admits it only when
    // resolution lands on the bundled tier, and unwritable
    // resolution fails earlier) and drift refuses the
    // unwritable database as a resolution error, recovery
    // still required
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("cannot be resolved"), "{error}");
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 0);
    assert!(state.is_server_recovery_required());
}

#[tokio::test]
async fn recover_present_journal_scans_the_bound_target_of_a_rolling_back_safety_journal() {
    // GIVEN a crashed database-only restore whose safety
    // funnel rewrote the journal to name the safety pair with
    // the bound bundled binary as its target, the override
    // tree absent, and a surviving server at that bound path
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_, mut journal) = swapped_fixture(&dir).await;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let bound_target = state
        .runtime_snapshot()
        .paths
        .memospot_cwd
        .join(crate::server_updater::journal::binary_file_name());
    std::fs::create_dir_all(bound_target.parent().expect("target dir")).expect("target dir");
    std::fs::write(&bound_target, b"bound binary").expect("bound target");
    crate::server_updater::test_support::make_executable(&bound_target);
    journal.phase = crate::server_updater::journal::JournalPhase::RollingBack;
    journal.target_binary_path = bound_target.clone();
    write_journal(&paths, &journal)
        .await
        .expect("rolling journal");
    std::fs::remove_dir_all(&paths.active_dir).expect("override tree absent");
    let _ = std::fs::remove_file(&harness_.pid_file);
    harness_.script_scan_results(vec![vec![], vec![identity(888)]]);
    harness_.script_termination_outcome(crate::managed_server::TerminationOutcome::Exited);
    let app = mock_app(state.clone());
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![Ok("26.11.3".to_string())]));
    let probe = Arc::new(fixed_probe(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the banner retry runs THEN the bound target is
    // scanned and terminated before the restore, so the
    // safety pair is never restored under the still-running
    // failed-restore server
    run_recover(app.handle(), &state, &state.server_updater, &ports).await;
    let session = state.server_updater.snapshot();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 1);
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        b"fake"
    );
}
