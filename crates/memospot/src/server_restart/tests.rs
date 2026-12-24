use super::*;
use crate::managed_server::TerminationOutcome;
use crate::managed_server::test_support::{bound, harness, managed_target};
use crate::runtime_config::test_support::{app_state, default_store, patch, store_with};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Mutex;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tempfile::TempDir;

/// Scripted readiness outcomes, consumed in order.
struct FakeReadyPort {
    results: Mutex<VecDeque<Result<String, ReadyError>>>,
}

impl FakeReadyPort {
    fn new(results: Vec<Result<String, ReadyError>>) -> Self {
        Self {
            results: Mutex::new(results.into()),
        }
    }
}

impl ReadyPort<tauri::test::MockRuntime> for FakeReadyPort {
    fn await_ready<'a>(
        &'a self,
        _app: &'a tauri::AppHandle<tauri::test::MockRuntime>,
        _status: &'a ServerStatus,
        _url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>> {
        let result = self
            .results
            .lock()
            .expect("readiness lock")
            .pop_front()
            .unwrap_or_else(|| Ok("0.26.0".to_string()));
        Box::pin(async move { result })
    }
}

fn mock_app(state: AppState) -> tauri::App<tauri::test::MockRuntime> {
    mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app should build")
}

#[tokio::test]
async fn restart_refuses_while_another_operation_holds_the_lock() {
    // GIVEN app state with the operation lock already claimed
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);
    let state = app_state(&store, dir.path());
    let snapshot_before = state.runtime_snapshot();
    let lock = state.server_operation_lock.clone();
    let _held_guard = lock.try_lock_owned().expect("lock should be free");
    let app = mock_app(state.clone());

    // WHEN a restart is attempted THEN it refuses immediately and
    // the bound snapshot is untouched
    let result = restart_managed_server(app.handle(), &state).await;

    assert!(!result.restarted);
    assert!(!result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("already in progress")
    );
    assert_eq!(state.runtime_snapshot(), snapshot_before);
}

#[tokio::test]
async fn restart_refuses_while_recovery_is_required() {
    // GIVEN app state under a journal recovery-required block
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);
    let state = app_state(&store, dir.path());
    state.set_server_recovery_required(true);
    let snapshot_before = state.runtime_snapshot();
    let app = mock_app(state.clone());

    // WHEN a restart is attempted THEN it refuses and the bound
    // snapshot is untouched
    let result = restart_managed_server(app.handle(), &state).await;

    assert!(!result.restarted);
    assert!(!result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("recovery is required")
    );
    assert_eq!(state.runtime_snapshot(), snapshot_before);
}

#[tokio::test]
async fn restart_with_unresolvable_candidate_leaves_the_old_server_untouched() {
    // GIVEN a current configuration whose custom data directory
    // does not exist, so candidate resolution must fail
    let dir = TempDir::new().expect("tempdir");
    let binary = dir.path().join("memos");
    std::fs::write(&binary, b"fake binary").expect("binary fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&binary).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).expect("executable");
    }
    let mut config = Config::default();
    config.memos.binary_path = Some(binary.to_string_lossy().into_owned());
    config.memos.data = Some(
        dir.path()
            .join("missing-data")
            .to_string_lossy()
            .into_owned(),
    );
    let store = crate::runtime_config::test_support::store_with(&dir, config.clone(), config);
    let state = app_state(&store, dir.path());
    let snapshot_before = state.runtime_snapshot();
    let app = mock_app(state.clone());

    // WHEN a restart is attempted THEN resolution fails before any
    // stop and the old snapshot stays bound
    let result = restart_managed_server(app.handle(), &state).await;

    assert!(!result.restarted);
    assert!(!result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("custom Memos data directory")
    );
    assert_eq!(state.runtime_snapshot(), snapshot_before);
}

/// App state wired to the fake process harness, a usable binary
/// fixture, and a saved port change diverging from the baseline.
async fn funnel_state(
    dir: &TempDir,
) -> (AppState, crate::managed_server::test_support::Harness) {
    let harness_ = harness(dir);
    let binary = dir.path().join("memos-fixture");
    std::fs::write(&binary, b"fake binary").expect("binary fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&binary).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).expect("executable");
    }
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let mut initial = Config::default();
    initial.memos.binary_path = Some(binary.to_string_lossy().into_owned());
    initial.memos.normalize();
    let store = store_with(dir, initial.clone(), initial);
    store
        .apply_patch_and_persist(&patch("/memos/port", json!(5231)))
        .await
        .expect("port patch");
    let mut old_memos = config::Memos::default();
    old_memos.binary_path = Some(binary.to_string_lossy().into_owned());
    let server = bound(dir, &harness_, managed_target(), old_memos, false);
    (AppState::new(server, store), harness_)
}

#[tokio::test]
async fn restart_applies_the_candidate_and_absorbs_the_baseline() {
    // GIVEN a saved port change and a fake server whose readiness
    // succeeds for the candidate
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    assert!(state.config.restart_required_now());
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.26.0".to_string())]);

    // WHEN the restart operation runs
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    // THEN the candidate runs, the baseline absorbed the hot tier,
    // and exactly one new server was spawned after the stop
    assert!(result.restarted);
    assert!(!result.critical);
    assert_eq!(result.error, None);
    assert!(!result.restart_required);
    assert!(!state.config.restart_required_now());
    assert!(state.runtime_snapshot().active_server.target.is_managed());
    assert_eq!(harness_.state.journal_count("kill_children"), 1);
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert_eq!(harness_.state.journal_count("spawn"), 1);
    // The one spawn came after the recorded server was stopped.
    let journal = harness_.state.journal();
    let terminate_position = journal
        .iter()
        .position(|entry| entry == "terminate_pid:4242")
        .expect("termination should be recorded");
    let spawn_position = journal
        .iter()
        .position(|entry| entry == "spawn")
        .expect("spawn should be recorded");
    assert!(terminate_position < spawn_position);
}

#[tokio::test]
async fn restart_rolls_back_to_the_old_snapshot_when_readiness_fails() {
    // GIVEN a saved port change and a candidate whose readiness
    // fails while the restored server's readiness succeeds
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Err(ReadyError::NotReady), Ok("0.25.0".to_string())]);

    // WHEN the restart operation runs
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    // THEN the old configuration is serving again, the failure is
    // reported as rolled back (not critical), and the saved
    // divergence is still reported as restart-required
    assert!(!result.restarted);
    assert!(!result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("previous server configuration restored")
    );
    assert!(result.restart_required);
    assert!(state.config.restart_required_now());
    assert!(state.runtime_snapshot().active_server.target.is_managed());
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        2
    );
}

#[tokio::test]
async fn restart_refuses_a_probe_that_would_flip_the_target_and_rolls_back() {
    // GIVEN a candidate whose remote URL pins the managed localhost
    // address at the saved port, with the probe scripted to move
    // to a different port (breaking the equivalence)
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    let remote_patch: json_patch::Patch = serde_json::from_value(json!([
        { "op": "replace", "path": "/memospot/remote/url", "value": "http://localhost:5231/" },
        { "op": "replace", "path": "/memospot/remote/enabled", "value": true },
    ]))
    .expect("remote patch");
    state
        .config
        .apply_patch_and_persist(&remote_patch)
        .await
        .expect("remote patch");
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.25.0".to_string())]);
    let probes: Mutex<VecDeque<Option<u16>>> = Mutex::new(vec![Some(5999), Some(5230)].into());
    let probe = |_preferred: u16| probes.lock().expect("probe lock").pop_front().unwrap();

    // WHEN the restart operation runs THEN the flip refuses the
    // apply before any port persist, and rollback restores the old
    // server with the saved candidate port untouched in current
    let result = restart_with_ready(app.handle(), &state, &ready, false, &probe).await;

    assert!(!result.restarted);
    assert!(!result.critical);
    let error = result.error.expect("error detail");
    assert!(error.contains("would switch the server target"), "{error}");
    assert!(
        error.contains("previous server configuration restored"),
        "{error}"
    );
    assert!(result.restart_required);
    assert_eq!(state.config.snapshot().current.memos.port, Some(5231));
    assert_eq!(state.runtime_snapshot().memos.port, Some(5230));
    assert!(state.runtime_snapshot().active_server.target.is_managed());
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        1
    );
}

#[tokio::test]
async fn restart_rollback_flip_fails_critical_without_rebinding_remote() {
    // GIVEN a baseline whose remote URL pins the managed localhost
    // address at the old port, and a candidate saved onto a new
    // equivalent port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let binary = dir.path().join("memos-fixture");
    std::fs::write(&binary, b"fake binary").expect("binary fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&binary).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).expect("executable");
    }
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let mut initial = Config::default();
    initial.memos.binary_path = Some(binary.to_string_lossy().into_owned());
    initial.memospot.remote.enabled = Some(true);
    initial.memospot.remote.url = Some("http://localhost:5230/".to_string());
    initial.memos.normalize();
    let store = store_with(&dir, initial.clone(), initial);
    let moving: json_patch::Patch = serde_json::from_value(json!([
        { "op": "replace", "path": "/memos/port", "value": 5231 },
        { "op": "replace", "path": "/memospot/remote/url", "value": "http://localhost:5231/" },
    ]))
    .expect("move patch");
    store
        .apply_patch_and_persist(&moving)
        .await
        .expect("move patch");
    let mut old_memos = config::Memos::default();
    old_memos.binary_path = Some(binary.to_string_lossy().into_owned());
    let server = bound(&dir, &harness_, managed_target(), old_memos, false);
    let state = AppState::new(server, store);
    let app = mock_app(state.clone());
    // The candidate readiness fails; the rollback probe then moves
    // the old port, which would flip the restored target to the
    // baseline's pinned localhost URL read as a remote target.
    let ready = FakeReadyPort::new(vec![Err(ReadyError::NotReady)]);
    let probes: Mutex<VecDeque<Option<u16>>> = Mutex::new(vec![Some(5231), Some(5999)].into());
    let probe = |_preferred: u16| probes.lock().expect("probe lock").pop_front().unwrap();

    // WHEN the restart operation runs
    let result = restart_with_ready(app.handle(), &state, &ready, false, &probe).await;

    // THEN rollback fails critical BEFORE rebinding: the old
    // managed snapshot stays bound and no second spawn happens
    assert!(!result.restarted);
    assert!(result.critical);
    assert!(result.error.expect("error detail").contains("would switch"));
    assert_eq!(state.runtime_snapshot().memos.port, Some(5230));
    assert!(state.runtime_snapshot().active_server.target.is_managed());
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        1
    );
}

#[tokio::test]
async fn restart_reports_critical_when_the_initial_stop_cannot_prove_stopped() {
    // GIVEN a saved port change whose previous server survives
    // the termination wait, so no stopped proof exists
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    harness_.script_termination_outcome(TerminationOutcome::TimedOut { executable: None });
    let snapshot_before = state.runtime_snapshot();
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.26.0".to_string())]);

    // WHEN the restart operation runs THEN it reports a critical
    // failure with the old snapshot bound and nothing spawned
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    assert!(!result.restarted);
    assert!(result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("still running")
    );
    assert_eq!(state.runtime_snapshot(), snapshot_before);
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        0
    );
}

#[tokio::test]
async fn restart_rolls_back_when_the_initial_checkpoint_cannot_be_verified() {
    // GIVEN a saved port change whose database file cannot be
    // checkpointed (not a SQLite database), so the initial clean
    // stop reports an unverified checkpoint
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    std::fs::write(dir.path().join("memos.db"), b"not a sqlite database").expect("garbage db");
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.25.0".to_string())]);

    // WHEN the restart operation runs THEN the checkpoint-failed
    // clean stop takes the rollback funnel and the old server is
    // restored instead of the app being left with no server
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    assert!(!result.restarted);
    assert!(!result.critical);
    let error = result.error.expect("error detail");
    assert!(
        error.contains("checkpoint could not be verified"),
        "{error}"
    );
    assert!(
        error.contains("previous server configuration restored"),
        "{error}"
    );
    assert!(result.restart_required);
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        1
    );
}

#[tokio::test]
async fn restart_rolls_back_when_the_demo_purge_fails() {
    // GIVEN a saved demo-mode change whose demo database path is a
    // directory, so the deferred purge cannot remove it
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = funnel_state(&dir).await;
    state
        .config
        .apply_patch_and_persist(&patch("/memos/mode", json!("demo")))
        .await
        .expect("mode patch");
    let demo_db = dir.path().join("memospot-data").join("memos_demo.db");
    std::fs::create_dir_all(&demo_db).expect("demo db as directory");
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.25.0".to_string())]);

    // WHEN the restart operation runs THEN the purge failure enters
    // the funnel: candidate never spawns, old server restored
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    assert!(!result.restarted);
    assert!(!result.critical);
    let error = result.error.expect("error detail");
    assert!(error.contains("failed to remove demo database"), "{error}");
    assert!(
        error.contains("previous server configuration restored"),
        "{error}"
    );
    assert!(result.restart_required);
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        1
    );
}

#[tokio::test]
async fn restart_refuses_when_recorded_orphan_survives_under_nonmanaged_runtime() {
    // GIVEN an old invalid-binary runtime with a recorded orphan
    // whose termination times out, and a saved usable binary
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    let binary = dir.path().join("memos-fixture");
    std::fs::write(&binary, b"fake binary").expect("binary fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&binary).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).expect("executable");
    }
    let missing = dir.path().join("missing-memos");
    let mut initial = Config::default();
    initial.memos.binary_path = Some(missing.to_string_lossy().into_owned());
    initial.memos.normalize();
    let mut current = initial.clone();
    current.memos.binary_path = Some(binary.to_string_lossy().into_owned());
    let store = store_with(&dir, current, initial);
    let mut old_memos = config::Memos::default();
    old_memos.binary_path = Some(missing.to_string_lossy().into_owned());
    let server = bound(
        &dir,
        &harness_,
        ServerTarget::InvalidBinary {
            path: missing.to_string_lossy().into_owned(),
        },
        old_memos,
        false,
    );
    let state = AppState::new(server, store);
    harness_.script_termination_outcome(TerminationOutcome::TimedOut { executable: None });
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.26.0".to_string())]);

    // WHEN the restart operation runs THEN it refuses critically
    // before spawning beside the surviving recorded orphan
    let result = restart_with_ready(app.handle(), &state, &ready, false, &|preferred| {
        portpicker::find_free_port(preferred)
    })
    .await;

    assert!(!result.restarted);
    assert!(result.critical);
    assert!(
        result
            .error
            .expect("error detail")
            .contains("could not be verified stopped")
    );
    assert!(matches!(
        state.runtime_snapshot().active_server.target,
        ServerTarget::InvalidBinary { .. }
    ));
    assert_eq!(
        harness_
            .state
            .journal()
            .iter()
            .filter(|entry| entry.as_str() == "spawn")
            .count(),
        0
    );
    assert!(
        harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "terminate_pid:4242")
    );
}

#[tokio::test]
async fn restart_persists_and_absorbs_a_probed_port_different_from_saved() {
    // GIVEN a saved port change and a probe scripted to land on a
    // different port than the saved one (the saved port was busy)
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness) = funnel_state(&dir).await;
    let app = mock_app(state.clone());
    let ready = FakeReadyPort::new(vec![Ok("0.26.0".to_string())]);
    let probe = |_preferred: u16| Some(6123);

    // WHEN the restart operation runs
    let result = restart_with_ready(app.handle(), &state, &ready, false, &probe).await;

    // THEN the probed port is persisted to current and absorbed
    // into the baseline, and the bound snapshot runs on it
    assert!(result.restarted);
    assert!(!result.restart_required);
    assert_eq!(state.config.snapshot().current.memos.port, Some(6123));
    assert!(!state.config.restart_required_now());
    assert_eq!(state.runtime_snapshot().memos.port, Some(6123));
    assert_eq!(
        state.runtime_snapshot().active_server.target,
        ServerTarget::Managed {
            url: "http://localhost:6123/".into()
        }
    );
}

#[test]
fn reconnect_decision_reloads_loader_and_same_origin_windows() {
    // GIVEN the rebound server URL
    let new_url = Url::parse("http://localhost:6123/").expect("new url");

    // WHEN a window is on the loader route THEN it reloads so the
    // loader flow re-reads fresh server state
    let loader = Url::parse("tauri://localhost/loader").expect("loader url");
    assert_eq!(
        reconnect_decision("main", &loader, &new_url),
        Reconnect::Reload
    );

    // WHEN a window already shows Memos from the rebound origin
    // THEN it reloads in place
    let spa = Url::parse("http://localhost:6123/explore?tab=notes").expect("spa url");
    assert_eq!(
        reconnect_decision("main", &spa, &new_url),
        Reconnect::Reload
    );
}

#[test]
fn reconnect_decision_navigates_port_changes_and_skips_settings() {
    // GIVEN the rebound server URL on a new port
    let new_url = Url::parse("http://localhost:6123/").expect("new url");

    // WHEN a Memos window sits on the old origin THEN it navigates
    // to the same path and query on the new origin
    let spa = Url::parse("http://localhost:5230/explore?tab=notes#top").expect("spa url");
    assert_eq!(
        reconnect_decision("main", &spa, &new_url),
        Reconnect::Navigate(
            Url::parse("http://localhost:6123/explore?tab=notes#top").expect("target")
        )
    );

    // WHEN the window is the settings window THEN it is left alone
    // even on the old origin
    assert_eq!(
        reconnect_decision("settings", &spa, &new_url),
        Reconnect::Skip
    );

    // AND the server-updater and backup-manager windows are
    // likewise left alone on the old origin
    assert_eq!(
        reconnect_decision("server-updater", &spa, &new_url),
        Reconnect::Skip
    );
    assert_eq!(
        reconnect_decision("backup-manager", &spa, &new_url),
        Reconnect::Skip
    );
}
