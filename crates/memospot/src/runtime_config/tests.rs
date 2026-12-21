use super::*;
use crate::managed_server::test_support::{bound, harness, managed_target};
use crate::window_state::WindowState;
use config::{Config, Memos};
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tempfile::TempDir;

#[test]
fn desired_configuration_and_runtime_context_are_separate() {
    // Kept as historical name for test output compatibility.
    let mut current = Config::default();
    current.memos.port = Some(5230);
    let mut runtime_memos = current.memos.clone();
    runtime_memos.port = Some(5231);

    let runtime = RuntimeContext {
        paths: RuntimePaths {
            memos_bin: PathBuf::new(),
            memos_data: PathBuf::new(),
            memos_db_file: PathBuf::new(),
            memospot_config_file: PathBuf::new(),
            memospot_cwd: PathBuf::new(),
            memospot_data: PathBuf::new(),
        },
        active_server: ActiveServer {
            target: ServerTarget::Managed {
                url: "http://localhost:5231/".into(),
            },
            user_agent: "test".into(),
        },
        memos: runtime_memos,
    };

    // The active runtime keeps the startup port while the current
    // configuration stays untouched.
    assert_eq!(runtime.memos.port, Some(5231));
    assert_eq!(current.memos.port, Some(5230));
    assert_eq!(
        runtime.active_server.target.url(),
        Some("http://localhost:5231/")
    );
}

#[cfg(debug_assertions)]
#[test]
fn debug_overrides_apply_to_runtime_memos_only() {
    let mut memos = config::Memos::default();
    let original_port = memos.port;

    apply_debug_overrides(&mut memos);

    assert_eq!(memos.mode.as_deref(), Some("demo"));
    assert_eq!(memos.demo, Some(true));
    assert_eq!(memos.port, Some(original_port.unwrap() + 1));
}

// Multi-thread flavor: the updater entry point uses
// block_in_place, which current-thread runtimes reject, matching
// the production runtime.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_persists_config_before_stopping_server() {
    // GIVEN a mock app with a changed theme, queued window
    // geometry, and a server whose stop steps witness the
    // config file at kill time
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let config_file = dir.path().join("memospot.yaml");
    *harness_
        .state
        .config_file_to_observe
        .lock()
        .expect("observe lock") = Some(config_file.clone());
    let mut current = Config::default();
    current.memospot.window.theme = Some("dark".to_string());
    let store = ConfigStore::new(current.clone(), Config::default(), config_file.clone());
    let app_state = AppState::new(
        bound(&dir, &harness_, managed_target(), Memos::default(), false),
        store,
    );
    app_state.window_states.queue(WindowState {
        maximized: false,
        width: 1440,
        height: 900,
        x: 42,
        y: 24,
    });
    let app = mock_builder()
        .manage(app_state)
        .build(mock_context(noop_assets()))
        .expect("mock app should build");

    // WHEN shutdown flushes, persists, and stops
    let state = app.state::<AppState>();
    state.shutdown().await.expect("shutdown should persist");

    // THEN the config file already held the flushed geometry and
    // the changed theme when the server stop began
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
    let config_during_stop = harness_
        .state
        .config_during_kill_children
        .lock()
        .expect("witness lock")
        .clone()
        .expect("config witness should be recorded at server stop")
        .expect("config file should exist before server stop");
    let config_during_stop: Config =
        serde_saphyr::from_str(&config_during_stop).expect("witness config should parse");
    let on_disk: Config = serde_saphyr::from_str(
        &std::fs::read_to_string(&config_file).expect("config file should exist"),
    )
    .expect("on-disk config should parse");
    let mut expected = current;
    expected.memospot.window.width = Some(1440);
    expected.memospot.window.height = Some(900);
    expected.memospot.window.x = Some(42);
    expected.memospot.window.y = Some(24);

    assert_eq!(config_during_stop, expected);
    assert_eq!(on_disk, expected);

    // WHEN shutdown runs again through the updater entry point,
    // called from async context like the plugin hook
    crate::updater::shutdown_before_update(&state);

    // THEN the coalesced stop leaves the journal and the on-disk
    // configuration unchanged

    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
    let on_disk_after_update: Config = serde_saphyr::from_str(
        &std::fs::read_to_string(&config_file).expect("config file should exist"),
    )
    .expect("on-disk config should parse");
    assert_eq!(on_disk_after_update, expected);
}

#[tokio::test]
async fn shutdown_returns_persistence_error_after_stopping_server() {
    // GIVEN a changed configuration whose persistence must fail
    // because the config path is a directory, and a server stop
    // that records its steps in the journal
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let mut current = Config::default();
    current.memospot.window.theme = Some("dark".to_string());
    let store = ConfigStore::new(current, Config::default(), dir.path().to_path_buf());
    let state = AppState::new(
        bound(&dir, &harness_, managed_target(), Memos::default(), false),
        store,
    );

    // WHEN shutdown runs with an unwritable config path
    let result = state.shutdown().await;

    // THEN the persistence error surfaces AND the server stop
    // still ran
    assert!(matches!(
        result,
        Err(crate::runtime_config::store::ConfigError::Persistence(_))
    ));
    assert_eq!(
        harness_.state.journal(),
        vec![
            "kill_children".to_string(),
            "terminate_pid:4242".to_string()
        ]
    );
}

#[test]
fn rebind_replaces_the_whole_snapshot_for_state_and_server() {
    // GIVEN app state whose server handle shares its runtime cell
    let dir = TempDir::new().expect("tempdir");
    let store = crate::runtime_config::test_support::default_store(&dir);
    let state = crate::runtime_config::test_support::app_state(&store, dir.path());
    assert_eq!(state.runtime_snapshot().memos.port, Some(5230));

    // WHEN a freshly resolved snapshot is rebound wholesale
    let mut rebound = state.runtime_snapshot();
    rebound.memos.port = Some(6123);
    rebound.active_server.target = ServerTarget::Managed {
        url: "http://localhost:6123/".into(),
    };
    state.rebind_runtime(rebound.clone());

    // THEN app state and the bound server observe exactly the new
    // snapshot, with no field of the old one surviving
    assert_eq!(state.runtime_snapshot(), rebound);
    assert_eq!(state.managed_memos_server.runtime_snapshot(), rebound);
}
