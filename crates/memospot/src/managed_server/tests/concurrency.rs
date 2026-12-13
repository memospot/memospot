use crate::managed_server::TerminationOutcome;
use crate::managed_server::test_support::*;
use config::Config;
use std::sync::Arc;
use tempfile::TempDir;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_stops_coalesce_to_one_sequence() {
    // GIVEN a PID file and a gate holding the first stop inside its wait
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        server_first.stop().await;
    });
    wait_for_terminate_start(&harness_).await;
    let server_second = server.clone();
    let second = tokio::spawn(async move {
        server_second.stop().await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // WHEN the gate releases THEN both stops finish after one sequence
    gate.wait().await;
    first.await.expect("first stop task");
    second.await.expect("second stop task");

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_start_waits_then_stops_spawned_server() {
    // GIVEN a spawn gate holding start inside the fake spawn
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let gate = Arc::new(std::sync::Barrier::new(2));
    *harness_.state.spawn_gate.lock().expect("spawn gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_start = server.clone();
    let start_handle = tokio::spawn(async move {
        let config = Config::default();
        server_start.start(&config).await
    });
    wait_for_spawn_start(&harness_).await;

    // THEN stop waits for the in-flight start instead of racing it.
    // Poll stop once as a witness: a correct stop registers on the
    // lifecycle and yields without touching the process, while a stop
    // that stole the starting claim records its stop sequence first.
    let mut stop = std::pin::pin!(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop must wait for the in-flight start"
    );
    assert!(
        !harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "kill_children"),
        "stop must not run its stop sequence while start holds the starting claim"
    );

    // WHEN spawn is released THEN start finishes and stop runs after it
    gate.wait();
    let start_result = start_handle.await.expect("start task");
    assert!(start_result.is_ok());
    stop.await;

    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_during_migration_waits_then_stops_spawned_server() {
    // GIVEN a migration gate holding start inside migration
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .migrate_gate
        .lock()
        .expect("migrate gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_start = server.clone();
    let start_handle = tokio::spawn(async move {
        let config = Config::default();
        server_start.start(&config).await
    });
    wait_for_migration_start(&harness_).await;

    // THEN stop waits for the in-flight migration instead of exiting
    // mid-migration. Poll stop once as a witness: a correct stop
    // registers on the lifecycle and yields without touching the
    // process, while a stop that stole the starting claim records its
    // stop sequence first.
    let mut stop = std::pin::pin!(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop must wait for the in-flight migration"
    );
    assert!(
        !harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "kill_children"),
        "stop must not run its stop sequence while start holds the starting claim"
    );

    // WHEN migration is released THEN spawn runs and stop runs after it
    gate.wait().await;
    let start_result = start_handle.await.expect("start task");
    assert!(start_result.is_ok());
    stop.await;

    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migration_panic_does_not_block_stop() {
    // GIVEN a migration port that panics, as production setup
    // dialog failures do
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    *harness_
        .state
        .migrate_panics
        .lock()
        .expect("panic flag lock") = true;
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_start = server.clone();
    let start_handle = tokio::spawn(async move {
        let config = Config::default();
        server_start.start(&config).await
    });
    wait_for_migration_start(&harness_).await;

    // WHEN the start task unwinds THEN the panic surfaces as a join error
    let start_result = start_handle.await;
    assert!(start_result.is_err());

    // THEN stop runs its sequence instead of waiting on the dead start
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("stop should not hang after a migration panic");

    assert_eq!(
        harness_.state.journal(),
        vec!["migrate".to_string(), "kill_children".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiter_retry_after_spawn_failure_keeps_starting_claim() {
    // GIVEN a spawn port that fails twice then succeeds, and a
    // migration gate holding each attempt inside migration
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .extend([
            Err(anyhow::anyhow!("boom")),
            Err(anyhow::anyhow!("boom again")),
            Ok(spawned_identity(4242)),
        ]);
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .migrate_gate
        .lock()
        .expect("migrate gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        let config = Config::default();
        server_first.start(&config).await
    });
    wait_for_migration_start(&harness_).await;
    let server_second = server.clone();
    let second = tokio::spawn(async move {
        let config = Config::default();
        server_second.start(&config).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // THEN the second start waits for the in-flight attempt
    assert!(!second.is_finished());

    // WHEN migration releases THEN the first attempt fails both
    // spawns and the waiter reclaims the claim, re-running migration
    gate.wait().await;
    wait_for_migration_start(&harness_).await;

    // AND the failed attempt is fully unwound, guard drop included,
    // before the witness observes the lifecycle
    let first_result = first.await.expect("first start task");
    assert!(first_result.is_err());

    // THEN stop waits for the retry instead of running early: the
    // failed attempt's guard drop must not clobber the retry's claim.
    // Poll stop once as a witness: a correct stop registers on the
    // lifecycle and yields without touching the process, while a stop
    // that stole the retry's claim records its stop sequence first.
    let mut stop = std::pin::pin!(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop must wait for the retry's starting claim"
    );
    assert!(
        !harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "kill_children"),
        "stop must not run its stop sequence while the retry holds the starting claim"
    );

    // WHEN the retry's migration releases THEN it spawns and stop runs after
    gate.wait().await;
    let second_result = second.await.expect("second start task");
    assert!(second_result.is_ok());
    stop.await;

    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "spawn".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_starts_spawn_once() {
    // GIVEN a spawn gate holding the first start inside the fake spawn
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let gate = Arc::new(std::sync::Barrier::new(2));
    *harness_.state.spawn_gate.lock().expect("spawn gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        let config = Config::default();
        server_first.start(&config).await
    });
    wait_for_spawn_start(&harness_).await;
    let server_second = server.clone();
    let second = tokio::spawn(async move {
        let config = Config::default();
        server_second.start(&config).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // WHEN spawn is released THEN both starts succeed after one spawn
    gate.wait();
    let first_result = first.await.expect("first start task");
    let second_result = second.await.expect("second start task");

    assert!(first_result.is_ok());
    assert!(second_result.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec!["migrate".to_string(), "spawn".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_restores_claim_so_retry_completes() {
    // GIVEN a PID file and a gate holding the first stop inside termination
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_ = server.clone();
    let first = tokio::spawn(async move {
        server_.stop().await;
    });
    wait_for_terminate_start(&harness_).await;

    // WHEN the first stop is aborted mid-sequence THEN its claim
    // drops unfinished and the PID file survives for the retry
    first.abort();
    assert!(
        first.await.is_err(),
        "aborted stop should surface as a join error"
    );
    assert!(harness_.pid_file.exists());

    // AND a start spawns nothing while the recorded process outcome
    // is unresolved
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );

    // WHEN a retry stop is aborted mid-termination as well THEN the
    // outcome is still unresolved and a start still spawns nothing.
    // A fresh gate holds it: the aborted first arrival may release
    // a reused barrier.
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(Arc::new(tokio::sync::Barrier::new(2)));
    let server_ = server.clone();
    let second = tokio::spawn(async move {
        server_.stop().await;
    });
    wait_for_terminate_start(&harness_).await;
    second.abort();
    assert!(
        second.await.is_err(),
        "aborted stop should surface as a join error"
    );
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = None;

    // THEN a final stop runs the full sequence to completion and a
    // further stop is a coalesced no-op
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang on the interrupted claim");
    server.stop().await;

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_of_running_server_restarts_on_start() {
    // GIVEN a started managed server and a gate holding a stop inside
    // termination, after the kill has been dispatched
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .extend([Ok(spawned_identity(4242)), Ok(spawned_identity(5353))]);
    assert!(server.start(&Config::default()).await.is_ok());
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate);
    let server_ = server.clone();
    let first = tokio::spawn(async move {
        server_.stop().await;
    });
    wait_for_terminate_start(&harness_).await;

    // WHEN the stop is aborted mid-sequence THEN its claim drops
    // unfinished and the PID file survives for the retry
    first.abort();
    assert!(
        first.await.is_err(),
        "aborted stop should surface as a join error"
    );
    assert!(harness_.pid_file.exists());
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = None;

    // THEN a later start spawns again instead of no-oping on the
    // restored state, and the PID file names the new process
    assert!(server.start(&Config::default()).await.is_ok());
    let actual: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
    )
    .expect("pid file should be JSON");
    assert_eq!(
        actual,
        serde_json::json!({
            "pid": 5353,
            "start_time": 1_700_000_000u64,
            "port": 5230,
            "executable": harness_.memos_bin.to_string_lossy(),
        })
    );
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
        ]
    );

    // AND a later stop runs the full sequence to completion, after
    // which start stays a no-op
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang");
    assert!(!harness_.pid_file.exists());
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:5353".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_of_surviving_server_blocks_respawn() {
    // GIVEN a started managed server whose verified process survives
    // the termination wait, with the checkpoint held in its retry
    // loop by a WAL whose database cannot be opened
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::TimedOut { executable: None };
    std::fs::create_dir(dir.path().join("memos.db")).expect("database path as directory");
    std::fs::write(dir.path().join("memos.db-wal"), b"").expect("wal file");
    // One poll runs the synchronous sequence (kill, timed-out
    // termination, survivor mark) to the checkpoint retry loop,
    // where the future pends; dropping it there deterministically
    // drops the claim after the survivor mark.
    let mut stop = Box::pin(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop should pend in the checkpoint wait after the timed-out termination"
    );

    // WHEN the stop future is dropped after the timed-out termination
    // THEN its claim drops unfinished and the PID file survives for
    // the retry
    drop(stop);
    assert!(harness_.pid_file.exists());

    // THEN a later start spawns nothing while the survivor may run
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );

    // AND a later stop retries termination to completion once the
    // checkpoint hold is released
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::Exited;
    std::fs::remove_file(dir.path().join("memos.db-wal")).expect("remove wal file");
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang");
    assert!(!harness_.pid_file.exists());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_of_surviving_record_blocks_respawn_before_start() {
    // GIVEN a recorded server that was never started in this run and
    // whose verified process survives the termination wait, with the
    // checkpoint held in its retry loop by a WAL whose database
    // cannot be opened (see the running-server variant above)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::TimedOut { executable: None };
    std::fs::create_dir(dir.path().join("memos.db")).expect("database path as directory");
    std::fs::write(dir.path().join("memos.db-wal"), b"").expect("wal file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    // One poll runs the synchronous sequence (kill, timed-out
    // termination, survivor mark) to the checkpoint retry loop,
    // where the future pends; dropping it there deterministically
    // drops the claim after the survivor mark.
    let mut stop = Box::pin(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop should pend in the checkpoint wait after the timed-out termination"
    );

    // WHEN the stop future is dropped after the timed-out termination
    // THEN its claim drops unfinished and the PID file survives for
    // the retry
    drop(stop);
    assert!(harness_.pid_file.exists());

    // THEN a later start spawns nothing while the survivor may run
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );

    // WHEN a retry stop is dropped after a refused termination,
    // which proves nothing about the survivor, THEN a later start
    // still spawns nothing
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::Refused;
    let mut stop = Box::pin(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop should pend in the checkpoint wait after the refused termination"
    );
    drop(stop);
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );

    // WHEN a retry stop then completes with the same refused
    // outcome THEN the stop still finishes, but the PID file stays
    // for the next launch and a later start spawns nothing
    std::fs::remove_file(dir.path().join("memos.db-wal")).expect("remove wal file");
    server.stop().await;
    assert!(harness_.pid_file.exists());
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );

    // THEN the finished stop stays terminal: a later start and stop
    // both spawn and run nothing
    assert!(server.start(&Config::default()).await.is_ok());
    server.stop().await;
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_after_resolution_lets_later_start_respawn() {
    // GIVEN a recorded server that was never started in this run and
    // whose termination resolves without a survivor, with the
    // checkpoint held in its retry loop by a WAL whose database
    // cannot be opened (see the surviving-server variants above)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::Exited;
    std::fs::create_dir(dir.path().join("memos.db")).expect("database path as directory");
    std::fs::write(dir.path().join("memos.db-wal"), b"").expect("wal file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN the stop future is dropped after the resolved termination
    // THEN its claim drops unfinished and the PID file survives for
    // the retry. One poll runs the synchronous sequence (kill,
    // resolved termination) to the checkpoint retry loop, where the
    // future pends.
    let mut stop = Box::pin(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop should pend inside the checkpoint retry loop after the resolved termination"
    );
    drop(stop);
    assert!(harness_.pid_file.exists());

    // THEN a later start spawns again instead of doing nothing
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
        ]
    );

    // AND a later stop runs the full sequence to completion once the
    // checkpoint hold is released
    std::fs::remove_file(dir.path().join("memos.db-wal")).expect("remove wal file");
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang");
    assert!(!harness_.pid_file.exists());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_stop_after_resolution_of_running_server_respawns() {
    // GIVEN a started managed server whose termination resolves,
    // with the checkpoint held in its retry loop by a WAL whose
    // database cannot be opened (see the surviving-server variants
    // above)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::Exited;
    std::fs::create_dir(dir.path().join("memos.db")).expect("database path as directory");
    std::fs::write(dir.path().join("memos.db-wal"), b"").expect("wal file");

    // WHEN the stop future is dropped after the resolved termination
    // THEN its claim drops unfinished and the PID file survives for
    // the retry. One poll runs the synchronous sequence (kill,
    // resolved termination) to the checkpoint retry loop, where the
    // future pends.
    let mut stop = Box::pin(server.stop());
    assert!(
        poll_once(stop.as_mut()).await.is_pending(),
        "stop should pend in the checkpoint wait after the resolved termination"
    );
    drop(stop);
    assert!(harness_.pid_file.exists());

    // THEN a later start spawns again instead of doing nothing
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
        ]
    );

    // AND a later stop runs the full sequence to completion once the
    // checkpoint hold is released
    std::fs::remove_file(dir.path().join("memos.db-wal")).expect("remove wal file");
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang");
    assert!(!harness_.pid_file.exists());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_waiter_completes_after_interrupted_stop_of_recorded_server() {
    // GIVEN a recorded server and a gate holding the first stop
    // inside termination
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        server_first.stop().await;
    });
    wait_for_terminate_start(&harness_).await;

    // THEN a second stop registers as a waiter instead of running
    // its sequence while the first stop holds the claim. Poll it
    // once as a witness: a correct stop registers on the lifecycle
    // and yields without touching the process.
    let mut second = Box::pin(server.stop());
    assert!(
        poll_once(second.as_mut()).await.is_pending(),
        "second stop must wait for the in-flight stop"
    );
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );

    // WHEN the first stop is aborted THEN the queued stop wakes,
    // claims from the blocked state, and runs the sequence
    first.abort();
    assert!(
        first.await.is_err(),
        "aborted stop should surface as a join error"
    );
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = None;
    tokio::time::timeout(std::time::Duration::from_secs(5), second)
        .await
        .expect("queued stop should not hang after the interrupted claim");

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeatedly_interrupted_stop_after_spawn_blocks_respawn() {
    // GIVEN a started managed server and a gate holding a stop
    // inside termination
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        server_first.stop().await;
    });
    wait_for_terminate_start(&harness_).await;

    // WHEN the first stop is aborted after dispatch THEN the
    // server is startable again, shown here without restarting it
    first.abort();
    assert!(
        first.await.is_err(),
        "aborted stop should surface as a join error"
    );

    // WHEN a second stop is aborted after dispatch, behind a fresh
    // gate (the aborted first arrival may release a reused
    // barrier), THEN provenance is not laundered: a later start
    // spawns nothing while the outcome is still unobserved
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(Arc::new(tokio::sync::Barrier::new(2)));
    let server_second = server.clone();
    let second = tokio::spawn(async move {
        server_second.stop().await;
    });
    wait_for_terminate_start(&harness_).await;
    second.abort();
    assert!(
        second.await.is_err(),
        "aborted stop should surface as a join error"
    );
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );

    // AND a final stop runs the full sequence to completion once
    // the gate is cleared
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = None;
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("final stop should not hang on the interrupted claims");
    assert!(!harness_.pid_file.exists());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_panicking_before_dispatch_restores_running() {
    // GIVEN a started managed server and a kill step that panics
    // before signalling anything
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_.state.kill_panics.lock().expect("kill panic lock") = true;
    let server_ = server.clone();
    let first = tokio::spawn(async move {
        server_.stop().await;
    });

    // WHEN the stop panics before dispatch THEN the panic surfaces
    // as a join error and the claim restores the running state
    assert!(
        first.await.is_err(),
        "panicking stop should surface as a join error"
    );

    // THEN a later start still spawns nothing, because nothing was
    // signalled to terminate
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec!["migrate".to_string(), "spawn".to_string()]
    );

    // WHEN a later stop is aborted after dispatch THEN the restored
    // running provenance lets a following start spawn again
    *harness_.state.kill_panics.lock().expect("kill panic lock") = false;
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = Some(gate);
    let server_ = server.clone();
    let second = tokio::spawn(async move {
        server_.stop().await;
    });
    wait_for_terminate_start(&harness_).await;
    second.abort();
    assert!(
        second.await.is_err(),
        "aborted stop should surface as a join error"
    );
    *harness_
        .state
        .terminate_gate
        .lock()
        .expect("terminate gate lock") = None;
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
        ]
    );

    // AND a later stop runs the full sequence to completion
    tokio::time::timeout(std::time::Duration::from_secs(5), server.stop())
        .await
        .expect("retry stop should not hang");
    assert!(!harness_.pid_file.exists());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}
