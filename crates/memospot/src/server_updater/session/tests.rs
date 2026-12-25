use super::*;

#[test]
fn begin_refuses_while_active_and_resets_between_operations() {
    // GIVEN a session that has begun an install
    let session = ServerUpdaterSession::default();
    session.begin(OperationKind::Install).expect("begin");

    // WHEN a second begin races THEN it refuses while active
    assert!(session.begin(OperationKind::Rollback).is_err());

    // AND after a terminal state a new operation begins clean:
    // cancel cleared, counters zeroed, kind replaced
    session.signal_cancel();
    session.fail("boom");
    session.begin(OperationKind::Rollback).expect("begin again");
    let snapshot = session.snapshot();
    assert_eq!(snapshot.kind, Some(OperationKind::Rollback));
    assert_eq!(snapshot.phase, OperationPhase::RollingBack);
    assert!(!session.is_cancelled());
    assert_eq!(snapshot.received_bytes, 0);
    assert_eq!(snapshot.error, None);
}

#[tokio::test]
async fn confirmation_wait_wakes_on_confirm_and_on_cancel() {
    // GIVEN a session paused awaiting confirmation
    let session = ServerUpdaterSession::default();
    session.begin(OperationKind::Install).expect("begin");
    session.set_awaiting_confirmation();

    // WHEN the user confirms THEN the wait resolves confirmed
    let waiting = session.clone();
    let handle = tokio::spawn(async move { waiting.wait_confirmation().await });
    session.confirm();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("wait should resolve")
        .expect("task should finish");
    assert_eq!(outcome, ConfirmOutcome::Confirmed);

    // AND a cancel landing during the wait resolves cancelled
    // instead of parking forever (the shutdown wakeup path)
    session.set_phase(OperationPhase::Succeeded);
    session.begin(OperationKind::Install).expect("begin again");
    session.set_awaiting_confirmation();
    let waiting = session.clone();
    let handle = tokio::spawn(async move { waiting.wait_confirmation().await });
    session.signal_cancel();
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("wait should resolve")
        .expect("task should finish");
    assert_eq!(outcome, ConfirmOutcome::Cancelled);
}

#[test]
fn progress_and_log_revisions_stay_monotonic_and_bounded() {
    // GIVEN a begun session
    let session = ServerUpdaterSession::default();
    session.begin(OperationKind::Install).expect("begin");
    let first = session.snapshot().revision;

    // WHEN progress and many log lines land
    // THEN revisions only increase and retention is capped
    session.progress(50, 100);
    for index in 0..60 {
        session.log(format!("line {index}"));
    }
    let snapshot = session.snapshot();
    assert!(snapshot.revision > first);
    assert_eq!(snapshot.received_bytes, 50);
    assert_eq!(snapshot.total_bytes, 100);
    assert_eq!(snapshot.log_lines.len(), MAX_LOG_LINES);
    assert_eq!(
        snapshot.log_lines.last().map(String::as_str),
        Some("line 59")
    );
}
