use super::*;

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

#[test]
fn paste_tokens_are_scoped_per_webview_label() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();
    let first = "a".repeat(32);
    let second = "b".repeat(32);

    // WHEN tokens are stored for two labels
    state.store_token("main", first.clone(), 1);
    state.store_token("settings", second.clone(), 2);

    // THEN each label reads its own token
    assert_eq!(state.token_for("main"), Some((first, 1)));
    assert_eq!(state.token_for("settings"), Some((second.clone(), 2)));

    // AND overwriting one label leaves the other alone
    let third = "c".repeat(32);
    state.store_token("main", third.clone(), 3);
    assert_eq!(state.token_for("main"), Some((third, 3)));
    assert_eq!(state.token_for("settings"), Some((second, 2)));

    // AND removing one label forgets only that token
    state.remove("main");
    assert_eq!(state.token_for("main"), None);
    assert!(state.token_for("settings").is_some());
}

#[test]
fn paste_single_flight_releases_on_drop() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();

    // WHEN a claim is held for one label
    let guard = state.try_acquire("main").expect("first claim should hold");

    // THEN a second claim for the same label fails while another label succeeds
    assert!(state.try_acquire("main").is_none());
    let _other = state
        .try_acquire("settings")
        .expect("other labels are independent");

    // AND dropping the guard frees the slot
    drop(guard);
    assert!(state.try_acquire("main").is_some());
}

#[test]
fn paste_epoch_increases_monotonically() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();

    // WHEN epochs are minted THEN each exceeds the last, starting at 1
    let first = state.next_epoch();
    let second = state.next_epoch();
    assert_eq!(first, 1);
    assert!(second > first);
}

use crate::managed_server::test_support::{bound, harness, managed_target, runtime_for};
use crate::window_state::{WindowState, WindowStateQueue};
use config::{Config, Memos};
use std::sync::{Arc, RwLock};
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tempfile::TempDir;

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
    let window_states = WindowStateQueue::new(store.clone(), false);
    window_states.queue(WindowState {
        maximized: false,
        width: 1440,
        height: 900,
        x: 42,
        y: 24,
    });
    let app_state = AppState {
        runtime: runtime_for(&dir, &harness_, managed_target(), Memos::default()),
        managed_memos_server: bound(
            &dir,
            &harness_,
            managed_target(),
            Memos::default(),
            false,
        ),
        config: store,
        memos_version: Arc::new(RwLock::new(None)),
        zoom_level: Arc::new(RwLock::new(1.0)),
        window_states,
        paste: PasteImageState::default(),
    };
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
            "wait_pid_exit:4242".to_string()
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
            "wait_pid_exit:4242".to_string()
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
    let state = AppState {
        runtime: runtime_for(&dir, &harness_, managed_target(), Memos::default()),
        managed_memos_server: bound(
            &dir,
            &harness_,
            managed_target(),
            Memos::default(),
            false,
        ),
        config: store.clone(),
        memos_version: Arc::new(RwLock::new(None)),
        zoom_level: Arc::new(RwLock::new(1.0)),
        window_states: WindowStateQueue::new(store, false),
        paste: PasteImageState::default(),
    };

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
            "wait_pid_exit:4242".to_string()
        ]
    );
}
