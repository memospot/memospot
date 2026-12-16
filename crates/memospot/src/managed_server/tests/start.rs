use crate::managed_server::ProcessIdentity;
use crate::managed_server::test_support::*;
use crate::remote::ServerTarget;
use config::{Config, Memos};
use std::collections::HashMap;
use tempfile::TempDir;

#[tokio::test]
async fn start_records_spec_and_saves_pid() {
    // GIVEN a managed runtime with a padded working dir and custom env vars
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let mut memos = Memos {
        working_dir: Some(format!("  {}  ", harness_.working_dir.display())),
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
        .push_back(Ok(spawned_identity(4242)));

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
    let actual: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
    )
    .expect("pid file should be JSON");
    assert_eq!(
        actual,
        serde_json::json!({
            "pid": 4242,
            "start_time": 1_700_000_000u64,
            "port": 5230,
            "executable": harness_.memos_bin.to_string_lossy(),
        })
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
        .extend([Err(anyhow::anyhow!("boom")), Ok(spawned_identity(4242))]);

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
    // AND the successful record is saved with its port and executable
    let actual: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
    )
    .expect("pid file should be JSON");
    assert_eq!(
        actual,
        serde_json::json!({
            "pid": 4242,
            "start_time": 1_700_000_000u64,
            "port": 5230,
            "executable": harness_.memos_bin.to_string_lossy(),
        })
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
            Err(anyhow::anyhow!("first spawn boom")),
            Err(anyhow::anyhow!("second spawn boom")),
        ]);

    // WHEN start runs THEN it gives up after the frozen two attempts
    let error = server.start(&Config::default()).await.unwrap_err();
    let message = format!("{error:#}");

    assert!(message.contains("first spawn boom"));
    assert!(message.contains("second spawn boom"));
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
            "terminate_pid:4242".to_string()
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
async fn start_saves_record_without_start_time_when_capture_missed() {
    // GIVEN a spawn port that could not record a start time
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = bound(&dir, &harness_, managed_target(), previous_memos(), false);
    harness_
        .state
        .spawn_results
        .lock()
        .expect("spawn results lock")
        .push_back(Ok(ProcessIdentity {
            pid: 4242,
            start_time: None,
        }));

    // WHEN start runs THEN the record holds the PID with its port and
    // executable but no start time
    let result = server.start(&Config::default()).await;

    assert!(result.is_ok());
    let actual: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
    )
    .expect("pid file should be JSON");
    assert_eq!(
        actual,
        serde_json::json!({
            "pid": 4242,
            "port": 5230,
            "executable": harness_.memos_bin.to_string_lossy(),
        })
    );
}
