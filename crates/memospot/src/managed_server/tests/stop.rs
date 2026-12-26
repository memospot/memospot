use crate::managed_server::test_support::*;
use crate::managed_server::{StopOutcome, TerminationOutcome};
use crate::remote::ServerTarget;
use config::Config;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use tempfile::TempDir;

#[tokio::test]
async fn stop_runs_sequence_and_removes_pid() {
    // GIVEN a PID file from a started server
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    *harness_
        .state
        .pid_file_to_observe
        .lock()
        .expect("observe lock") = Some(harness_.pid_file.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN children die first, the PID file outlives
    // the wait, and it is gone afterwards
    server.stop().await;

    // Children die before the recorded PID is terminated, and the
    // PID file outlives that termination wait.
    let journal = harness_.state.journal();
    let kill_position = journal
        .iter()
        .position(|entry| entry == "kill_children")
        .expect("kill_children should be recorded");
    let terminate_position = journal
        .iter()
        .position(|entry| entry == "terminate_pid:4242")
        .expect("termination should be recorded");
    assert!(kill_position < terminate_position);
    assert_eq!(
        *harness_
            .state
            .pid_existed_during_terminate
            .lock()
            .expect("observed lock"),
        Some(true)
    );
    let mut legacy_identity = spawned_identity(4242);
    legacy_identity.start_time = None;
    assert_eq!(
        *harness_
            .state
            .terminated_identities
            .lock()
            .expect("terminated lock"),
        vec![legacy_identity]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_checkpoints_wal_into_main_database() {
    // GIVEN a WAL database whose only copy of a row lives in the
    // WAL of a still-open writer connection, as left behind by a
    // killed server process
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let db_file = dir.path().join("memos.db");
    let wal_file = db_file.with_extension("db-wal");
    std::fs::write(&db_file, b"").expect("create database file");
    let writer = crate::sqlite::get_database_connection(&db_file)
        .await
        .expect("writer connection");
    writer
        .execute_unprepared("PRAGMA journal_mode=WAL;")
        .await
        .expect("enable WAL");
    writer
        .execute_unprepared("CREATE TABLE notes (body TEXT NOT NULL);")
        .await
        .expect("create table");
    writer
        .execute_unprepared("INSERT INTO notes (body) VALUES ('checkpoint-probe-row');")
        .await
        .expect("insert row");
    let main_db_bytes = std::fs::read(&db_file).expect("main database file");
    assert!(
        !main_db_bytes
            .windows(b"checkpoint-probe-row".len())
            .any(|window| window == b"checkpoint-probe-row"),
        "row should live only in the WAL before stop"
    );
    assert!(
        std::fs::metadata(&wal_file).expect("WAL file").len() > 0,
        "WAL should be non-empty before stop"
    );
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let stop_task = tokio::spawn(async move {
        server.stop().await;
    });

    // WHEN stop runs THEN it finishes while the writer is still
    // open (its checkpoint step truncates the WAL), signalled by
    // task completion rather than polling the WAL size
    tokio::time::timeout(std::time::Duration::from_secs(10), stop_task)
        .await
        .expect("stop should finish while the writer is still open")
        .expect("stop task");

    assert!(
        matches!(std::fs::metadata(&wal_file), Ok(metadata) if metadata.len() == 0),
        "stop should truncate the WAL while the writer is still open"
    );
    writer.close().await.expect("close writer");
    assert!(!harness_.pid_file.exists());

    // THEN the row is readable from the main database afterwards
    let connection = crate::sqlite::get_database_connection(&db_file)
        .await
        .expect("reopen database");
    let row = connection
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT body FROM notes",
        ))
        .await
        .expect("query notes")
        .expect("inserted row should be present");
    let body: String = row.try_get("", "body").expect("body column");
    assert_eq!(body, "checkpoint-probe-row");
    connection.close().await.expect("close reopened database");
}

#[tokio::test]
async fn stop_unmanaged_is_noop() {
    // GIVEN a remote target with a stale PID file
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = bound(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com".into(),
        },
        previous_memos(),
        false,
    );

    // WHEN stop runs THEN nothing is touched
    server.stop().await;

    assert_eq!(harness_.state.journal_count("kill_children"), 0);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 0);
    assert!(harness_.pid_file.exists());
}

#[tokio::test]
async fn stop_before_start_cleans_stale_pid() {
    // GIVEN a stale PID file and no start in this run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN the stale PID is still waited out and removed
    server.stop().await;

    assert_eq!(harness_.state.journal_count("kill_children"), 1);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert!(!harness_.pid_file.exists());
}

#[tokio::test]
async fn double_stop_runs_sequence_once() {
    // GIVEN a PID file from a started server
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs twice THEN the sequence executes exactly once
    server.stop().await;
    server.stop().await;

    assert_eq!(harness_.state.journal_count("kill_children"), 1);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
}

#[tokio::test]
async fn stop_without_pid_file_skips_terminate() {
    // GIVEN no PID file, as after a failed start
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN it kills children and terminates no PID
    server.stop().await;

    assert_eq!(harness_.state.journal_count("kill_children"), 1);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 0);
}

#[tokio::test]
async fn stop_passes_recorded_identity_to_termination() {
    // GIVEN a PID file holding a recorded process identity
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN termination receives the recorded identity
    // and the PID file is removed afterwards
    server.stop().await;

    assert_eq!(
        *harness_
            .state
            .terminated_identities
            .lock()
            .expect("terminated lock"),
        vec![spawned_identity(4242)]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test]
async fn stop_with_unterminable_server_skips_checkpoint_and_keeps_pid_file() {
    // GIVEN a started managed server whose matching process survives
    // the termination wait, with a WAL that would hold the checkpoint
    // in its retry loop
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

    // WHEN stop runs THEN it finishes without entering the checkpoint
    // wait and leaves the PID file for the next launch to recover or
    // block on
    let mut stop = std::pin::pin!(server.stop());
    assert!(
        matches!(
            poll_once(stop.as_mut()).await,
            std::task::Poll::Ready(StopOutcome::SurvivorPossible)
        ),
        "stop should skip the checkpoint wait and report the survivor after timed-out termination"
    );

    assert!(harness_.pid_file.exists());
}

#[tokio::test]
async fn stop_with_malformed_pid_file_skips_termination_and_removes_file() {
    // GIVEN a PID file whose recorded identity cannot be parsed
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 not-a-start-time").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN nothing is terminated and the file is
    // still removed
    server.stop().await;

    assert_eq!(harness_.state.journal_count("kill_children"), 1);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 0);
    assert!(!harness_.pid_file.exists());
}

#[tokio::test]
async fn stop_prefers_recorded_executable_over_runtime() {
    // GIVEN a JSON record with an executable differing from the
    // runtime binary, as after the binary moved mid-run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let persisted = dir.path().join("persisted-memos");
    let record = serde_json::json!({
        "pid": 4242,
        "start_time": 1_700_000_000u64,
        "port": 5230,
        "executable": persisted.to_string_lossy(),
    });
    std::fs::write(&harness_.pid_file, record.to_string()).expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN termination receives the recorded
    // executable, which is what the server actually runs
    server.stop().await;

    assert_eq!(
        *harness_
            .state
            .terminated_expected_binaries
            .lock()
            .expect("expected binaries lock"),
        vec![Some(persisted)]
    );
}

#[tokio::test]
async fn stop_for_restart_clean_stop_allows_later_start() {
    // GIVEN a started managed server
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());

    // WHEN a restart stop runs THEN it reports a clean stop and a
    // later start spawns a replacement instead of no-opping
    let outcome = server.stop_for_restart().await;
    assert!(matches!(
        outcome,
        StopOutcome::CleanStop {
            checkpoint: crate::managed_server::CheckpointOutcome::Verified
        }
    ));
    assert!(server.start(&Config::default()).await.is_ok());

    assert_eq!(harness_.state.journal_count("spawn"), 2);
}

#[tokio::test]
async fn stop_for_restart_dispatched_pid_gone_at_poll_is_a_clean_stop() {
    // GIVEN a started managed server whose dispatch exited it
    // before the termination poll, so the poll finds the
    // recorded pid simply gone (the fast demo-server race:
    // kill_children wins, terminate_pid sees nothing to kill)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    harness_.script_kill_children_pids(vec![4242]);

    // WHEN a restart stop runs THEN it reports the clean stop
    // this sequence performed, so callers that restart a
    // previously running server do restart it
    let outcome = server.stop_for_restart().await;
    assert!(matches!(
        outcome,
        StopOutcome::CleanStop {
            checkpoint: crate::managed_server::CheckpointOutcome::Verified
        }
    ));
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 2);
}

#[tokio::test]
async fn stop_for_restart_recorded_pid_gone_without_dispatch_reports_not_running() {
    // GIVEN a started managed server whose recorded pid is
    // already gone at the termination poll, with no dispatch
    // having signalled it (it died before this stop began)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;

    // WHEN a restart stop runs THEN it positively verifies no
    // recorded server is running, so a previously stopped
    // server stays stopped for callers gating on the outcome
    let outcome = server.stop_for_restart().await;
    assert_eq!(outcome, StopOutcome::VerifiedNotRunning);
}

#[tokio::test]
async fn stop_for_restart_survivor_blocks_later_start() {
    // GIVEN a started managed server whose termination times out
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::TimedOut { executable: None };

    // WHEN a restart stop runs THEN it reports the possible survivor
    // and a later start spawns nothing on the same database
    let outcome = server.stop_for_restart().await;
    assert_eq!(outcome, StopOutcome::SurvivorPossible);
    assert!(server.start(&Config::default()).await.is_ok());
    assert!(harness_.pid_file.exists());
    assert_eq!(harness_.state.journal_count("spawn"), 1);
}

#[tokio::test]
async fn stop_for_restart_verified_other_process_reports_not_running() {
    // GIVEN a started managed server whose recorded PID now
    // verifiably belongs to another process
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::VerifiedOtherProcess;

    // WHEN a restart stop runs THEN it positively verifies the
    // recorded server is not running and a later start spawns again
    let outcome = server.stop_for_restart().await;
    assert_eq!(outcome, StopOutcome::VerifiedNotRunning);
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 2);
}

#[tokio::test]
async fn stop_for_restart_verified_other_from_blocked_cleans_pid_and_respawns() {
    // GIVEN a started server whose first restart stop timed out,
    // leaving the lifecycle blocked with the PID record in place
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::TimedOut { executable: None };
    assert_eq!(
        server.stop_for_restart().await,
        StopOutcome::SurvivorPossible
    );
    assert!(harness_.pid_file.exists());

    // WHEN a retry restart stop verifies the recorded PID now
    // belongs to another process THEN it reports positively
    // verified not-running, removes the stale PID record, and a
    // later start spawns again
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::VerifiedOtherProcess;
    assert_eq!(
        server.stop_for_restart().await,
        StopOutcome::VerifiedNotRunning
    );
    assert!(!harness_.pid_file.exists());
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 2);
}

#[tokio::test]
async fn stop_for_restart_unverified_from_not_started_keeps_pid_and_blocks() {
    // GIVEN a stale PID record whose live identity cannot be
    // inspected, with no server started in this run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    harness_.script_termination_outcome(TerminationOutcome::IdentityUnverifiable);

    // WHEN a restart stop runs THEN it reports the unverified
    // refusal, keeps the PID record the blocked state needs, and
    // a later start spawns nothing
    assert_eq!(
        server.stop_for_restart().await,
        StopOutcome::UnverifiedRefused
    );
    assert!(harness_.pid_file.exists());
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 0);

    // WHEN a retry stop then resolves the termination THEN the
    // record is cleaned and a later start spawns again
    harness_.script_termination_outcome(TerminationOutcome::Exited);
    assert!(matches!(
        server.stop_for_restart().await,
        StopOutcome::CleanStop { .. }
    ));
    assert!(!harness_.pid_file.exists());
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 1);
}

#[tokio::test]
async fn stop_for_restart_unverified_refusal_reports_unverified() {
    // GIVEN a started managed server whose live identity cannot be
    // inspected during termination
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    assert!(server.start(&Config::default()).await.is_ok());
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::IdentityUnverifiable;

    // WHEN a restart stop runs claimed from running THEN it reports
    // the unverified refusal; the dispatched-from-running finish
    // leaves the server startable again
    let outcome = server.stop_for_restart().await;
    assert_eq!(outcome, StopOutcome::UnverifiedRefused);
    assert!(server.start(&Config::default()).await.is_ok());
    assert_eq!(harness_.state.journal_count("spawn"), 2);
}
