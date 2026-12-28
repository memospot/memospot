use super::super::{run_restore_database_body, run_restore_paired_body};
use super::support::{backup_db_sha256, claim, create_backup_at, fixture, insert_row};
use crate::backup_manager::session::{ManagerOperationKind, ManagerOperationPhase};
use crate::paired_backup::create_database_backup;
use crate::readiness::ReadyError;
use crate::server_updater::journal::updater_paths;
use crate::server_updater::test_support::{db_path_of, zip_bytes};
use tempfile::TempDir;

#[tokio::test]
async fn restore_paired_returns_the_pair_and_keeps_a_safety_backup() {
    // GIVEN a current database that has diverged from an older
    // paired backup (26.11.2)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.2".to_string())]).await;
    insert_row(&db_path_of(&fx.state), "target-row").await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    let target_db_sha256 = backup_db_sha256(&target);
    insert_row(&db_path_of(&fx.state), "current-row").await;

    // WHEN the paired backup is restored THEN the exact target
    // database serves again, a safety backup of the diverged
    // state exists, and the journal is gone
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    assert_eq!(snapshot.result_version.as_deref(), Some("26.11.2"));
    assert_eq!(
        crate::paired_backup::hash_file(&db_path_of(&fx.state))
            .await
            .expect("db hash"),
        target_db_sha256
    );
    let safety_id = snapshot.safety_backup_id.expect("safety id");
    let safety_dir = fx.backups_dir().join("paired").join(&safety_id);
    assert!(safety_dir.exists(), "safety backup retained for undo");
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    assert!(!paths.journal_file.exists(), "journal deleted on success");
    let active = crate::server_updater::journal::read_active_record(&paths)
        .await
        .expect("active record rewritten");
    assert_eq!(active.tag, "26.11.2");
}

#[tokio::test]
async fn restore_paired_failed_start_funnels_back_to_the_safety_pair() {
    // GIVEN a paired restore whose restored server fails its
    // readiness gate, with the safety start succeeding after
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Err(ReadyError::NotReady), Ok("26.11.3".to_string())],
    )
    .await;
    insert_row(&db_path_of(&fx.state), "target-row").await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    insert_row(&db_path_of(&fx.state), "current-row").await;

    // WHEN the restore runs THEN the safety pair is restored
    // and serving, the journal is consumed, and the outcome
    // states the binary was restored too
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::RolledBack,
        "snapshot: {snapshot:?}"
    );
    let error = snapshot.error.expect("error");
    assert!(error.contains("binary included"), "error: {error}");
    let safety_id = snapshot.safety_backup_id.expect("safety id");
    let safety_dir = fx.backups_dir().join("paired").join(&safety_id);
    let safety_manifest = crate::paired_backup::read_paired_manifest(&safety_dir)
        .await
        .expect("safety manifest");
    assert_eq!(
        crate::paired_backup::hash_file(&db_path_of(&fx.state))
            .await
            .expect("db hash"),
        backup_db_sha256(&safety_manifest)
    );
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    assert!(
        !paths.journal_file.exists(),
        "journal consumed by the funnel"
    );
}

#[tokio::test]
async fn restore_funnel_port_stays_aligned_after_a_failed_first_start() {
    // GIVEN a restore whose first start gate fails, with the
    // probe selecting a new port on every rebind (5231, then
    // 5232) because the preferred port is taken each time
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Err(ReadyError::NotReady), Ok("26.11.3".to_string())],
    )
    .await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    let probes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let probes_ = probes.clone();
    let ports = crate::whole_server::WholeServerPorts {
        ready: fx.ready.clone(),
        probe_port: std::sync::Arc::new(move |_| {
            Some(
                if probes_.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    5231
                } else {
                    5232
                },
            )
        }),
        is_debug: false,
    };

    // WHEN the restore funnels to safety THEN current config,
    // restart baseline, and the serving runtime all agree on
    // the funnel's probed port
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::RolledBack,
        "snapshot: {snapshot:?}"
    );
    assert_eq!(fx.state.config.snapshot().current.memos.port, Some(5232));
    assert_eq!(
        fx.state.config.restart_baseline_snapshot().memos.port,
        Some(5232)
    );
    assert_eq!(fx.state.runtime_snapshot().memos.port, Some(5232));
}

#[tokio::test]
async fn restore_cancel_during_safety_capture_leaves_a_stopped_server_stopped() {
    // GIVEN a restore against a server that was not running,
    // with a watcher task that cancels as soon as the safety
    // capture phase is observed
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    std::fs::remove_file(&fx.harness_.pid_file).expect("remove pid record");
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;

    // WHEN the restore runs and cancel lands during the safety
    // capture THEN the operation ends cancelled with the
    // journal deleted and no server started
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    let session_ = session.clone();
    let canceller = tokio::spawn(async move {
        session_
            .wait_for_phase(ManagerOperationPhase::Creating)
            .await;
        session_.signal_cancel();
    });
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;
    tokio::time::timeout(std::time::Duration::from_secs(5), canceller)
        .await
        .expect("canceller finishes")
        .expect("canceller task");

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Cancelled,
        "snapshot: {snapshot:?}"
    );
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    assert!(!paths.journal_file.exists(), "journal deleted on cancel");
    assert_eq!(
        fx.harness_.state.journal_count("spawn"),
        0,
        "stopped server stays stopped"
    );
}

#[tokio::test]
async fn restore_cancel_after_successful_gate_funnels_to_safety() {
    // GIVEN a paired restore whose readiness gate signals
    // cancel from inside the gate and then reports ready
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Ok("26.11.2".to_string()), Ok("26.11.3".to_string())],
    )
    .await;
    insert_row(&db_path_of(&fx.state), "target-row").await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    insert_row(&db_path_of(&fx.state), "current-row").await;
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    let session_ = session.clone();
    *fx.ready.on_ready.lock().expect("on_ready lock") =
        Some(std::sync::Arc::new(move || session_.signal_cancel()));

    // WHEN the restore runs THEN the post-gate cancel converts
    // to the safety funnel instead of reporting success
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::RolledBack,
        "snapshot: {snapshot:?}"
    );
    let error = snapshot.error.expect("error");
    assert!(error.contains("cancelled during start"), "error: {error}");
    let safety_id = snapshot.safety_backup_id.expect("safety id");
    let safety_dir = fx.backups_dir().join("paired").join(&safety_id);
    let safety_manifest = crate::paired_backup::read_paired_manifest(&safety_dir)
        .await
        .expect("safety manifest");
    assert_eq!(
        crate::paired_backup::hash_file(&db_path_of(&fx.state))
            .await
            .expect("db hash"),
        backup_db_sha256(&safety_manifest)
    );
}

#[tokio::test]
async fn restore_database_failed_start_funnels_back_to_the_safety_pair() {
    // GIVEN a database-only restore whose restored server
    // fails its readiness gate, with the safety start after it
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Err(ReadyError::NotReady), Ok("26.11.3".to_string())],
    )
    .await;
    insert_row(&db_path_of(&fx.state), "zip-row").await;
    crate::sqlite::checkpoint_verified(&db_path_of(&fx.state))
        .await
        .expect("checkpoint");
    let zip_path = create_database_backup(
        &fx.backups_dir(),
        &db_path_of(&fx.state),
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");
    insert_row(&db_path_of(&fx.state), "current-row").await;

    // WHEN the restore runs THEN the full safety pair is
    // serving again and the outcome states the binary was
    // restored too
    let session = claim(&fx, ManagerOperationKind::RestoreDatabase);
    run_restore_database_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        zip_path
            .file_name()
            .expect("zip name")
            .to_string_lossy()
            .as_ref(),
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::RolledBack,
        "snapshot: {snapshot:?}"
    );
    let error = snapshot.error.expect("error");
    assert!(error.contains("binary included"), "error: {error}");
    let safety_id = snapshot.safety_backup_id.expect("safety id");
    let safety_dir = fx.backups_dir().join("paired").join(&safety_id);
    let safety_manifest = crate::paired_backup::read_paired_manifest(&safety_dir)
        .await
        .expect("safety manifest");
    assert_eq!(
        crate::paired_backup::hash_file(&db_path_of(&fx.state))
            .await
            .expect("db hash"),
        backup_db_sha256(&safety_manifest)
    );
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    assert!(
        !paths.journal_file.exists(),
        "journal consumed by the funnel"
    );
}

#[tokio::test]
async fn restore_paired_refuses_drift_before_stopping() {
    // GIVEN a backup whose manifest names a different database
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    let manifest_path = fx
        .backups_dir()
        .join("paired")
        .join(&target.backup_id)
        .join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    manifest["source_db_path"] = serde_json::json!("/elsewhere/memos_prod.db");
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).expect("json"),
    )
    .expect("rewrite manifest");

    // WHEN the restore runs THEN it refuses naming both paths
    // and the server was never stopped
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("/elsewhere/memos_prod.db"), "error: {error}");
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn restore_refuses_a_configured_binary_path_before_stopping() {
    // GIVEN a custom binary path in the saved configuration
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target-binary").await;
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.binary_path = Some("/opt/custom-memos".to_string());
        })
        .await
        .expect("persist config");

    // WHEN a restore runs THEN it refuses before stopping
    let session = claim(&fx, ManagerOperationKind::RestorePaired);
    run_restore_paired_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("custom Memos binary path"), "error: {error}");
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn restore_database_installs_only_the_database_set() {
    // GIVEN a pre-migration zip of a database with a known row
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok("26.11.3".to_string())]).await;
    insert_row(&db_path_of(&fx.state), "zip-row").await;
    // Checkpoint so the zip's main file alone carries the row.
    crate::sqlite::checkpoint_verified(&db_path_of(&fx.state))
        .await
        .expect("checkpoint");
    let zip_db_bytes = std::fs::read(db_path_of(&fx.state)).expect("source db");
    let zip_path = create_database_backup(
        &fx.backups_dir(),
        &db_path_of(&fx.state),
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");
    insert_row(&db_path_of(&fx.state), "current-row").await;
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    let override_before = std::fs::read(&paths.active_binary).expect("override binary");

    // WHEN the database-only restore runs THEN the database is
    // replaced while binary tier and active record stay put
    let session = claim(&fx, ManagerOperationKind::RestoreDatabase);
    run_restore_database_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        zip_path
            .file_name()
            .expect("zip name")
            .to_string_lossy()
            .as_ref(),
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(
        snapshot.phase,
        ManagerOperationPhase::Succeeded,
        "snapshot: {snapshot:?}"
    );
    assert_eq!(
        std::fs::read(db_path_of(&fx.state)).expect("db"),
        zip_db_bytes
    );
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("override binary"),
        override_before,
        "binary tier untouched"
    );
    assert!(
        crate::server_updater::journal::read_active_record(&paths)
            .await
            .is_none(),
        "active record untouched"
    );
    assert!(snapshot.safety_backup_id.is_some(), "safety pair retained");
    assert!(!paths.journal_file.exists(), "journal deleted on success");
}

#[tokio::test]
async fn restore_database_refuses_a_bound_binary_the_saved_config_does_not_resolve() {
    // GIVEN a bound runtime serving a custom binary while the
    // saved config resolves the override tier (a switch not
    // yet applied): a database-only restore rebinds from the
    // saved config, so it would silently switch binaries
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let alt_binary = dir.path().join("alt-memos");
    std::fs::write(&alt_binary, b"alt binary").expect("alt binary");
    crate::server_updater::test_support::make_executable(&alt_binary);
    let mut runtime = fx.state.runtime_snapshot();
    runtime.paths.memos_bin = alt_binary.clone();
    fx.state.rebind_runtime(runtime);
    let zip_path = create_database_backup(
        &fx.backups_dir(),
        &db_path_of(&fx.state),
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");
    let db_before = std::fs::read(db_path_of(&fx.state)).expect("db before");

    // WHEN the database-only restore runs THEN it refuses
    // before stopping, naming both binaries
    let session = claim(&fx, ManagerOperationKind::RestoreDatabase);
    run_restore_database_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        zip_path
            .file_name()
            .expect("zip name")
            .to_string_lossy()
            .as_ref(),
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("different Memos binary"), "error: {error}");
    assert_eq!(std::fs::read(db_path_of(&fx.state)).expect("db"), db_before);
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn restore_database_refused_in_demo_mode() {
    // GIVEN demo mode in the saved configuration
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let zip_path = create_database_backup(
        &fx.backups_dir(),
        &db_path_of(&fx.state),
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.demo = Some(true);
            config.memos.mode = Some("demo".to_string());
        })
        .await
        .expect("persist config");

    // WHEN the database-only restore runs THEN it refuses
    let session = claim(&fx, ManagerOperationKind::RestoreDatabase);
    run_restore_database_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        zip_path
            .file_name()
            .expect("zip name")
            .to_string_lossy()
            .as_ref(),
    )
    .await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    let error = snapshot.error.expect("error");
    assert!(error.contains("demo"), "error: {error}");
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn restore_database_integrity_failure_aborts_untouched() {
    // GIVEN a well-formed entry set whose database is garbage
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let db_before = std::fs::read(db_path_of(&fx.state)).expect("db before");
    let zip = zip_bytes(&dir, &[("memos_prod.db", b"not a sqlite database")])
        .await
        .expect("zip fixture");
    let zip_name = "db-20260101-000000-pre-migration.zst.zip";
    std::fs::create_dir_all(fx.backups_dir()).expect("backups dir");
    std::fs::write(fx.backups_dir().join(zip_name), zip).expect("write zip");

    // WHEN the restore runs THEN the pre-stop integrity gate
    // aborts with the destination byte-identical
    let session = claim(&fx, ManagerOperationKind::RestoreDatabase);
    run_restore_database_body(fx.app.handle(), &fx.state, &session, &fx.ports, zip_name).await;

    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    assert_eq!(
        std::fs::read(db_path_of(&fx.state)).expect("db after"),
        db_before
    );
    assert_eq!(fx.harness_.state.journal_count("kill_children"), 0);
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}
