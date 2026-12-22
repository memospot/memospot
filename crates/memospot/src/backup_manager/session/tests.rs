use super::*;

#[test]
fn begin_refuses_while_an_operation_is_active() {
    // GIVEN a session running an operation
    let session = BackupManagerSession::new();
    session.begin(ManagerOperationKind::Create).expect("begin");

    // WHEN a second operation begins THEN it refuses without
    // disturbing the running snapshot
    let before = session.snapshot();
    assert!(session.begin(ManagerOperationKind::Delete).is_err());
    let after = session.snapshot();
    assert_eq!(after.phase, before.phase);
    assert_eq!(after.kind, Some(ManagerOperationKind::Create));
    assert_eq!(after.revision, before.revision);
}

#[test]
fn cancel_signal_is_seen_by_waiters_and_reset_by_begin() {
    // GIVEN an idle session
    let session = BackupManagerSession::new();

    // WHEN cancel is signalled THEN the flag reads back
    session.signal_cancel();
    assert!(session.is_cancelled());

    // AND a new operation begins THEN the flag is fresh
    session.begin(ManagerOperationKind::Verify).expect("begin");
    assert!(!session.is_cancelled());
    assert_eq!(session.snapshot().phase, ManagerOperationPhase::Verifying);
}

#[tokio::test]
async fn wait_for_phase_observes_transitions() {
    // GIVEN a session with no operation
    let session = BackupManagerSession::new();

    // WHEN the phase is awaited THEN a later transition wakes it
    let session_ = session.clone();
    let waiting = tokio::spawn(async move {
        session_
            .wait_for_phase(ManagerOperationPhase::Succeeded)
            .await;
    });
    session.begin(ManagerOperationKind::Delete).expect("begin");
    session.succeed(None, Some("paired-x".to_string()), None);
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("wait completes")
        .expect("wait task");
}
