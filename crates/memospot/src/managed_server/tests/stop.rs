use crate::managed_server::TerminationOutcome;
use crate::managed_server::test_support::*;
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

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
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

    // WHEN stop runs THEN it truncates the WAL while the writer
    // is still open, which only its checkpoint step can do
    let mut wal_truncated = false;
    for _ in 0..500 {
        if matches!(std::fs::metadata(&wal_file), Ok(metadata) if metadata.len() == 0) {
            wal_truncated = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    writer.close().await.expect("close writer");
    stop_task.await.expect("stop task");

    assert!(
        wal_truncated,
        "stop should truncate the WAL while the writer is still open"
    );
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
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

    assert_eq!(harness_.state.journal(), Vec::<String>::new());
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

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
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

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
}

#[tokio::test]
async fn stop_without_pid_file_skips_terminate() {
    // GIVEN no PID file, as after a failed start
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN it kills children and terminates no PID
    server.stop().await;

    assert_eq!(harness_.state.journal(), vec!["kill_children".to_string()]);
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
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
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
    let mut stop = Box::pin(server.stop());
    assert!(
        matches!(poll_once(stop.as_mut()).await, std::task::Poll::Ready(())),
        "stop should skip the checkpoint wait after timed-out termination"
    );

    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "kill_children".to_string(),
            "terminate_pid:4242".to_string(),
        ]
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

    assert_eq!(harness_.state.journal(), vec!["kill_children".to_string()]);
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
