use crate::remote::ServerTarget;
use config::{Config, Memos};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

use super::test_support::*;

#[test]
fn recover_without_pid_file_never_pings() {
    // GIVEN no PID file from a previous run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN nothing is probed or killed
    server.recover_orphaned(&previous_memos());

    assert_eq!(harness_.state.journal(), Vec::<String>::new());
}

#[test]
fn recover_ping_false_leaves_pid_file_and_skips_kill() {
    // GIVEN a leftover PID file whose server no longer responds
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN it pings once and kills nothing
    server.recover_orphaned(&previous_memos());

    assert_eq!(
        harness_.state.journal(),
        vec!["ping:http://localhost:5230/:2000".to_string()]
    );
    // AND the PID file is left for the next start to overwrite
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242"
    );
}

#[test]
fn recover_ping_true_kills_recorded_pid() {
    // GIVEN a leftover PID file whose server still responds
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it pings, then kills the recorded PID
    server.recover_orphaned(&previous_memos());

    assert_eq!(
        harness_.state.journal(),
        vec![
            "ping:http://localhost:5230/:2000".to_string(),
            "kill_pid:4242".to_string(),
        ]
    );
}

#[tokio::test]
async fn start_records_spec_and_saves_pid() {
    // GIVEN a managed runtime with a working dir and custom env vars
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let mut memos = Memos {
        working_dir: Some(harness_.working_dir.to_string_lossy().into_owned()),
        ..previous_memos()
    };
    memos.env.enabled = Some(true);
    memos.env.vars = Some(HashMap::from([
        ("CUSTOM_X".into(), "1".into()),
        ("MEMOS_PORT".into(), "9999".into()),
    ]));
    let server = bound(&dir, &harness_, managed_target(), memos, false);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .push_back(Ok(4242));

    // WHEN start runs THEN it spawns once and saves the PID file
    let result = server.start(&Config::default()).await;

    assert!(result.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec!["migrate".to_string(), "spawn".to_string()]
    );
    let specs = harness_.state.specs.lock().expect("specs lock").clone();
    assert_eq!(specs.len(), 1);
    let captured = &specs[0];
    assert_eq!(
        captured.program,
        harness_.memos_bin.to_string_lossy().into_owned()
    );
    assert_eq!(captured.cwd, harness_.working_dir);
    assert_eq!(
        captured.envs.get("MEMOS_PORT").map(String::as_str),
        Some("5230")
    );
    assert_eq!(captured.envs.get("CUSTOM_X").map(String::as_str), Some("1"));
    assert!(!captured.stream_logs);
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn start_retries_after_failure_and_repairs_permissions() {
    use std::os::unix::fs::PermissionsExt;

    // GIVEN a binary stub without the executable bit
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::set_permissions(&harness_.memos_bin, std::fs::Permissions::from_mode(0o600))
        .expect("chmod stub");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .extend([Err(anyhow::anyhow!("boom")), Ok(4242)]);

    // WHEN start runs THEN it repairs permissions and retries
    let result = server.start(&Config::default()).await;

    assert!(result.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "spawn".to_string()
        ]
    );
    let mode = std::fs::metadata(&harness_.memos_bin)
        .expect("binary stub metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755);
    // AND the successful PID is saved
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242"
    );
}

#[tokio::test]
async fn start_fails_after_two_attempts_without_pid_file() {
    // GIVEN a spawn port that always fails
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .extend([
            Err(anyhow::anyhow!("boom")),
            Err(anyhow::anyhow!("boom again")),
        ]);

    // WHEN start runs THEN it gives up after the frozen two attempts
    let result = server.start(&Config::default()).await;

    assert!(result.is_err());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "migrate".to_string(),
            "spawn".to_string(),
            "spawn".to_string()
        ]
    );
    assert!(!harness_.pid_file.exists());
}

#[tokio::test]
async fn start_unmanaged_is_noop() {
    // GIVEN a remote target
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com".into(),
        },
        previous_memos(),
        false,
    );

    // WHEN start runs THEN nothing spawns
    let result = server.start(&Config::default()).await;

    assert!(result.is_ok());
    assert_eq!(harness_.state.journal(), Vec::<String>::new());
}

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
            "wait_pid_exit:4242".to_string()
        ]
    );
    assert_eq!(
        *harness_
            .state
            .pid_existed_during_wait
            .lock()
            .expect("observed lock"),
        Some(true)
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
            "wait_pid_exit:4242".to_string()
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
            "wait_pid_exit:4242".to_string()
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
            "wait_pid_exit:4242".to_string()
        ]
    );
}

#[tokio::test]
async fn start_after_stop_is_noop() {
    // GIVEN a lifecycle that already stopped
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    server.stop().await;

    // WHEN start runs THEN it quietly does nothing instead of
    // respawning or surfacing an error during shutdown
    let result = server.start(&Config::default()).await;

    assert!(result.is_ok());
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "wait_pid_exit:4242".to_string()
        ]
    );
}

#[tokio::test]
async fn start_twice_spawns_once() {
    // GIVEN a running managed server
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN start runs again THEN it is a no-op
    assert!(server.start(&Config::default()).await.is_ok());
    assert!(server.start(&Config::default()).await.is_ok());

    assert_eq!(
        harness_.state.journal(),
        vec!["migrate".to_string(), "spawn".to_string()]
    );
}

#[tokio::test]
async fn stop_without_pid_file_skips_wait() {
    // GIVEN no PID file, as after a failed start
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);

    // WHEN stop runs THEN it kills children and does not wait on a PID
    server.stop().await;

    assert_eq!(harness_.state.journal(), vec!["kill_children".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_stops_coalesce_to_one_sequence() {
    // GIVEN a PID file and a gate holding the first stop inside its wait
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *harness_.state.wait_gate.lock().expect("wait gate lock") = Some(gate.clone());
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    let server_first = server.clone();
    let first = tokio::spawn(async move {
        server_first.stop().await;
    });
    for _ in 0..10_000 {
        if harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "wait_pid_exit:4242")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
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
            "wait_pid_exit:4242".to_string()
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
            "wait_pid_exit:4242".to_string(),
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
            "wait_pid_exit:4242".to_string(),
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
    for _ in 0..10_000 {
        if harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "migrate")
        {
            break;
        }
        tokio::task::yield_now().await;
    }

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
            Ok(4242),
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
            "wait_pid_exit:4242".to_string(),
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
    for _ in 0..10_000 {
        if harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "spawn")
        {
            break;
        }
        tokio::task::yield_now().await;
    }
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
