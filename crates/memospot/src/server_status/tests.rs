use super::*;
use std::time::Duration;

fn spawn_failure() -> ServerSpawnFailure {
    ServerSpawnFailure {
        path: "/opt/memos/memos".to_string(),
        error: "spawn failed: permission denied".to_string(),
    }
}

#[test]
fn recorded_version_and_failure_are_read_back() {
    // GIVEN a fresh status
    let status = ServerStatus::default();

    // WHEN the readiness probe and the spawn task record their outcomes
    // THEN both are readable through the interface
    status.record_version("0.24.1".to_string());
    status.record_spawn_failure(spawn_failure());
    assert_eq!(status.version(), Some("0.24.1".to_string()));
    assert_eq!(status.spawn_failure(), Some(spawn_failure()));
}

#[test]
fn clones_alias_the_same_status() {
    // GIVEN a status and a clone held by another task
    let status = ServerStatus::default();
    let clone = status.clone();

    // WHEN the clone records both outcomes
    // THEN the original observes them
    clone.record_version("0.24.1".to_string());
    clone.record_spawn_failure(spawn_failure());
    assert_eq!(status.version(), Some("0.24.1".to_string()));
    assert_eq!(status.spawn_failure(), Some(spawn_failure()));
}

#[test]
fn clearing_spawn_failure_removes_the_recorded_failure() {
    // GIVEN a recorded spawn failure
    let status = ServerStatus::default();
    status.record_spawn_failure(spawn_failure());
    assert_eq!(status.spawn_failure(), Some(spawn_failure()));

    // WHEN the failure is cleared THEN no failure reads back, and a
    // later failure records afresh
    status.clear_spawn_failure();
    assert_eq!(status.spawn_failure(), None);
    status.record_spawn_failure(spawn_failure());
    assert_eq!(status.spawn_failure(), Some(spawn_failure()));
}

#[tokio::test]
async fn wait_spawn_failure_returns_for_already_recorded_failure() {
    // GIVEN a spawn failure recorded before anyone waits
    let status = ServerStatus::default();
    status.record_spawn_failure(spawn_failure());

    // WHEN a waiter starts THEN it returns the recorded failure
    // without parking
    let failure = tokio::time::timeout(Duration::from_secs(5), status.wait_spawn_failure())
        .await
        .expect("wait should return for an already-recorded failure");
    assert_eq!(failure, spawn_failure());
}

#[tokio::test]
async fn wait_spawn_failure_returns_when_failure_recorded_during_wait() {
    // GIVEN a waiter about to park on the spawn-failure signal
    let status = ServerStatus::default();
    let (about_to_wait_tx, about_to_wait_rx) = tokio::sync::oneshot::channel::<()>();
    let waiter_status = status.clone();
    let waiter = tokio::spawn(async move {
        let _ = about_to_wait_tx.send(());
        waiter_status.wait_spawn_failure().await
    });
    about_to_wait_rx
        .await
        .expect("waiter should signal before waiting");

    // WHEN a spawn failure is recorded THEN the waiter returns and the
    // failure is readable. Recording may land before or after the
    // waiter parks; the pre-recorded check covers the former and the
    // broadcast the latter, so completion is deterministic either way.
    status.record_spawn_failure(spawn_failure());
    let failure = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("waiter should return after the failure is recorded")
        .expect("waiter task should not panic");
    assert_eq!(failure, spawn_failure());
    assert_eq!(status.spawn_failure(), Some(spawn_failure()));
}
