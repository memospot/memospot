use super::super::run_create_body;
use super::support::{claim, fixture};
use crate::backup_manager::session::{ManagerOperationKind, ManagerOperationPhase};
use crate::server_updater::test_support::write_database;
use crate::whole_server::WholeServerPorts;
use std::sync::Arc;
use tempfile::TempDir;

#[tokio::test]
async fn create_running_server_restarts_and_names_the_backup() {
    // GIVEN a running managed server at 26.11.3
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.3".to_string())]).await;

    // WHEN a manual backup is created THEN it captures the pair
    // from==to==current version and the server restarts after
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    let backup_id = snapshot.result_backup_id.expect("backup id");
    let manifest = crate::paired_backup::read_paired_manifest(
        &fx.backups_dir().join("paired").join(&backup_id),
    )
    .await
    .expect("manifest readable");
    assert_eq!(manifest.from_version.as_deref(), Some("26.11.3"));
    assert_eq!(manifest.to_version.as_deref(), Some("26.11.3"));
    assert!(
        fx.harness_.state.journal_count("spawn") > 0,
        "server restarted"
    );
}

#[tokio::test]
async fn create_in_demo_mode_restarts_the_server_it_stopped() {
    // GIVEN saved demo config + bound demo runtime, and a stop
    // whose termination reports the recorded pid already gone
    // (kill_children exited the fast demo server before the
    // termination poll, as production adapters race)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.3".to_string())]).await;
    fx.harness_
        .script_termination_outcome(crate::managed_server::TerminationOutcome::NotRunning);
    fx.harness_.script_kill_children_pids(vec![4242]);
    let mut runtime = fx.state.runtime_snapshot();
    runtime.memos.mode = Some("demo".to_string());
    runtime.memos.demo = Some(true);
    runtime.paths.memos_db_file = runtime.paths.memospot_data.join("memos_demo.db");
    fx.state.rebind_runtime(runtime.clone());
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.mode = Some("demo".to_string());
            config.memos.demo = Some(true);
            config.memos.normalize();
        })
        .await
        .expect("persist demo config");
    write_database(&runtime.paths.memos_db_file).await;

    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    assert!(
        fx.harness_.state.journal_count("spawn") > 0,
        "server restarted, journal: {:?}",
        fx.harness_.state.journal()
    );
    assert!(
        !runtime.paths.memos_db_file.exists(),
        "demo db purged before restart"
    );
}

#[tokio::test]
async fn create_in_debug_demo_mode_restarts_the_server_it_stopped() {
    // GIVEN prod saved config + debug-forced demo bound runtime,
    // and a stop whose termination reports the recorded pid
    // already gone (kill_children exited it first, as production
    // adapters race)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.3".to_string())]).await;
    fx.harness_
        .script_termination_outcome(crate::managed_server::TerminationOutcome::NotRunning);
    fx.harness_.script_kill_children_pids(vec![4242]);
    let mut runtime = fx.state.runtime_snapshot();
    runtime.memos.mode = Some("demo".to_string());
    runtime.memos.demo = Some(true);
    runtime.memos.port = Some(5231);
    runtime.active_server.target = crate::remote::ServerTarget::Managed {
        url: "http://localhost:5231/".to_string(),
    };
    runtime.paths.memos_db_file = runtime.paths.memospot_data.join("memos_demo.db");
    fx.state.rebind_runtime(runtime.clone());
    write_database(&runtime.paths.memos_db_file).await;
    let ports = WholeServerPorts {
        ready: fx.ready.clone(),
        probe_port: Arc::new(|preferred: u16| Some(preferred)),
        is_debug: true,
    };

    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    assert!(
        fx.harness_.state.journal_count("spawn") > 0,
        "server restarted, journal: {:?}",
        fx.harness_.state.journal()
    );
    assert!(
        !runtime.paths.memos_db_file.exists(),
        "demo db purged before restart"
    );
}

#[tokio::test]
async fn create_stopped_server_leaves_it_stopped() {
    // GIVEN a managed server that is not running (no PID record)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    std::fs::remove_file(&fx.harness_.pid_file).expect("remove pid record");

    // WHEN a manual backup is created THEN the backup lands and
    // no server is started afterwards
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Succeeded);
    let backup_id = snapshot.result_backup_id.expect("backup id");
    assert!(
        fx.backups_dir().join("paired").join(&backup_id).exists(),
        "backup directory persisted"
    );
    assert_eq!(
        fx.harness_.state.journal_count("spawn"),
        0,
        "no server spawned"
    );
}

#[tokio::test]
async fn create_cancel_after_stop_still_finishes_backup_and_restarts() {
    // GIVEN a running server with a ready gate that signals
    // cancel from inside the restart
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.3".to_string())]).await;
    let session = claim(&fx, ManagerOperationKind::Create);
    let session_ = session.clone();
    *fx.ready.on_ready.lock().expect("on_ready lock") =
        Some(Arc::new(move || session_.signal_cancel()));

    // WHEN create runs THEN the cancel landing during the
    // restart does not strand the server or lose the backup
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Succeeded);
    assert!(snapshot.result_backup_id.is_some());
    assert!(fx.harness_.state.journal_count("spawn") > 0);
}

#[tokio::test]
async fn create_refuses_when_the_bound_target_is_remote() {
    // GIVEN a bound remote runtime with a saved local
    // configuration (a switch not yet applied by a restart):
    // the state snapshot disables mutations, and the backend
    // gate must agree even though local files exist
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let mut runtime = fx.state.runtime_snapshot();
    runtime.active_server.target = crate::remote::ServerTarget::Remote {
        url: "https://example.com/".into(),
    };
    fx.state.rebind_runtime(runtime);

    // WHEN create runs THEN it refuses naming the remote
    // target and writes no backup
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("remote"), "error: {error}");
    assert!(snapshot.result_backup_id.is_none());
}

#[tokio::test]
async fn create_refuses_a_saved_binary_diverging_from_the_bound_one() {
    // GIVEN a usable custom binary saved in Settings after the
    // bound runtime started (a switch not yet applied): the
    // restart rebind would swap binaries under the version gate
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let alt_binary = dir.path().join("alt-memos");
    std::fs::write(&alt_binary, b"alt binary").expect("alt binary");
    crate::server_updater::test_support::make_executable(&alt_binary);
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.binary_path = Some(alt_binary.to_string_lossy().into_owned());
        })
        .await
        .expect("persist config");

    // WHEN create runs THEN it refuses before stopping, naming
    // both binaries, and writes no backup
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("different Memos binary"), "error: {error}");
    assert!(snapshot.result_backup_id.is_none());
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn create_gate_failure_with_surviving_candidate_does_not_respawn() {
    // GIVEN a create whose post-backup start gate fails and
    // whose candidate then survives its stop (termination
    // times out, scripted from inside the failing gate)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Err(crate::readiness::ReadyError::NotReady)]).await;
    let fake_state_ = fx.harness_.state.clone();
    *fx.ready.on_ready.lock().expect("on_ready lock") = Some(std::sync::Arc::new(move || {
        fake_state_.script_termination_outcome(
            crate::managed_server::TerminationOutcome::TimedOut { executable: None },
        );
    }));

    // WHEN create runs THEN the backup is retained, a spawn
    // failure is recorded, and no second server is spawned
    // beside the surviving candidate
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &fx.ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Failed,
        "snapshot: {snapshot:?}"
    );
    assert!(snapshot.result_backup_id.is_some(), "backup retained");
    assert!(
        fx.state.server_status.spawn_failure().is_some(),
        "spawn failure recorded"
    );
    assert_eq!(fx.harness_.state.journal_count("spawn"), 1);
}

#[tokio::test]
async fn create_gate_failure_restart_absorbs_the_probed_port() {
    // GIVEN a create whose post-backup start gate fails once,
    // with the probe selecting a port different from the
    // configured one
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![
            Err(crate::readiness::ReadyError::NotReady),
            Ok("26.11.3".to_string()),
        ],
    )
    .await;
    let ports = WholeServerPorts {
        ready: fx.ready.clone(),
        probe_port: Arc::new(|_| Some(5231)),
        is_debug: false,
    };

    // WHEN create runs THEN the backup is retained, the
    // previous state serves again, and the probed port is
    // absorbed into the restart baseline like a successful
    // restart (no spurious restart-required on the next save)
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Failed,
        "snapshot: {snapshot:?}"
    );
    assert!(snapshot.result_backup_id.is_some());
    assert_eq!(
        fx.state.config.restart_baseline_snapshot().memos.port,
        Some(5231)
    );
    assert_eq!(fx.state.config.snapshot().current.memos.port, Some(5231));
}

#[tokio::test]
async fn create_rebind_failure_restarts_the_previous_server() {
    // GIVEN a running server whose port probe finds no free port
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let ports = WholeServerPorts {
        ready: fx.ready.clone(),
        probe_port: Arc::new(|_| None),
        is_debug: false,
    };

    // WHEN create runs THEN the backup lands, the previous
    // server is restarted by the abort path, and the session
    // still names the backup it managed to write
    let session = claim(&fx, ManagerOperationKind::Create);
    run_create_body(fx.app.handle(), &fx.state, &session, &ports).await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Failed,
        "snapshot: {snapshot:?}"
    );
    let backup_id = snapshot.result_backup_id.expect("backup id retained");
    assert!(fx.backups_dir().join("paired").join(&backup_id).exists());
    assert!(
        fx.harness_.state.journal_count("spawn") > 0,
        "previous server restarted"
    );
    assert!(
        fx.state.server_status.spawn_failure().is_none(),
        "no spawn failure recorded while the previous server serves"
    );
}
