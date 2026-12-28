use super::super::{run_delete_body, run_verify_body};
use super::support::{claim, create_backup_at, fixture};
use crate::backup_manager::session::{ManagerOperationKind, ManagerOperationPhase};
use crate::paired_backup::create_database_backup;
use crate::server_updater::journal::updater_paths;
use crate::server_updater::test_support::db_path_of;
use tempfile::TempDir;

#[tokio::test]
async fn verify_reports_per_entry_outcomes_without_stopping() {
    // GIVEN one good paired backup, one tampered, and one
    // unreadable pre-migration archive
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let good = create_backup_at(&fx, &dir, "26.11.2", b"good-binary").await;
    let tampered = create_backup_at(&fx, &dir, "26.11.1", b"tampered-binary").await;
    let tampered_binary = fx
        .backups_dir()
        .join("paired")
        .join(&tampered.backup_id)
        .join(format!("{}.zst.zip", tampered.binary.file_name));
    std::fs::write(&tampered_binary, b"tampered").expect("tamper binary archive");
    let garbage_name = "db-20260102-000000-pre-migration.zst.zip";
    std::fs::write(fx.backups_dir().join(garbage_name), b"not a zip").expect("garbage zip");

    {
        let session = claim(&fx, ManagerOperationKind::Verify);
        run_verify_body(&fx.state, &session, &good.backup_id).await;
    }
    let verified = fx.session().verification.expect("verification");
    assert!(verified.ok, "good backup verifies: {verified:?}");

    {
        let session = claim(&fx, ManagerOperationKind::Verify);
        run_verify_body(&fx.state, &session, &tampered.backup_id).await;
    }
    let verified = fx.session().verification.expect("verification");
    assert!(!verified.ok, "tampered backup fails: {verified:?}");

    {
        let session = claim(&fx, ManagerOperationKind::Verify);
        run_verify_body(&fx.state, &session, garbage_name).await;
    }
    let verified = fx.session().verification.expect("verification");
    assert!(!verified.ok, "garbage archive fails: {verified:?}");
    assert_eq!(
        fx.harness_.state.journal_count("kill_children"),
        0,
        "verify never stops the server"
    );
    assert_eq!(fx.harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn delete_removes_paired_and_pre_migration_backups() {
    // GIVEN one paired backup and one pre-migration archive
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let paired = create_backup_at(&fx, &dir, "26.11.2", b"binary").await;
    let zip_path = create_database_backup(
        &fx.backups_dir(),
        &db_path_of(&fx.state),
        "db-20260101-000000-pre-migration.zst.zip",
    )
    .await
    .expect("zip database");

    // WHEN each is deleted THEN its directory/file is gone
    let session = claim(&fx, ManagerOperationKind::Delete);
    run_delete_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &paired.backup_id,
    )
    .await;
    assert_eq!(fx.session().phase, ManagerOperationPhase::Succeeded);
    assert!(
        !fx.backups_dir()
            .join("paired")
            .join(&paired.backup_id)
            .exists()
    );

    let zip_name = zip_path
        .file_name()
        .expect("zip name")
        .to_string_lossy()
        .into_owned();
    let session = claim(&fx, ManagerOperationKind::Delete);
    run_delete_body(fx.app.handle(), &fx.state, &session, &fx.ports, &zip_name).await;
    assert_eq!(fx.session().phase, ManagerOperationPhase::Succeeded);
    assert!(!zip_path.exists());
}

#[tokio::test]
async fn delete_refuses_journal_referenced_and_recovery_backups() {
    // GIVEN a journal naming one backup as target and another
    // as its safety pair
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![]).await;
    let target = create_backup_at(&fx, &dir, "26.11.2", b"target").await;
    let safety = create_backup_at(&fx, &dir, "26.11.3", b"safety").await;
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    let mut journal = crate::server_updater::journal::rolling_back_journal(
        &target,
        &fx.backups_dir(),
        &paths,
        5230,
        None,
        paths.active_binary.clone(),
    );
    journal.safety_backup_id = Some(safety.backup_id.clone());
    crate::server_updater::journal::write_journal(&paths, &journal)
        .await
        .expect("write journal");

    // WHEN either referenced backup is deleted THEN both refuse
    for id in [&target.backup_id, &safety.backup_id] {
        let session = claim(&fx, ManagerOperationKind::Delete);
        run_delete_body(fx.app.handle(), &fx.state, &session, &fx.ports, id).await;
        let snapshot = fx.session();
        assert_eq!(
            snapshot.phase,
            ManagerOperationPhase::Failed,
            "delete of {id}: {snapshot:?}"
        );
        assert!(snapshot.error.expect("error").contains("install journal"));
        assert!(fx.backups_dir().join("paired").join(id).exists());
    }

    // AND while recovery is required every delete refuses
    crate::server_updater::journal::delete_journal(&paths)
        .await
        .expect("delete journal");
    fx.state.set_server_recovery_required(true);
    let session = claim(&fx, ManagerOperationKind::Delete);
    run_delete_body(
        fx.app.handle(),
        &fx.state,
        &session,
        &fx.ports,
        &target.backup_id,
    )
    .await;
    let snapshot = fx.session();
    assert_eq!(snapshot.phase, ManagerOperationPhase::Failed);
    assert!(
        snapshot
            .error
            .expect("error")
            .contains("recovery is required")
    );
    assert!(
        fx.backups_dir()
            .join("paired")
            .join(&target.backup_id)
            .exists()
    );
}
