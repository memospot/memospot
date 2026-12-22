use super::*;
use crate::runtime_config::ConfigStore;
use crate::runtime_config::test_support::app_state;
use crate::server_updater::session::OperationKind;
use serde_json::json;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{INVOKE_KEY, MockRuntime, mock_builder, mock_context, noop_assets};
use tauri::webview::InvokeRequest;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;
use url::Url;

fn build_app(store: ConfigStore, data: &std::path::Path) -> App<MockRuntime> {
    mock_builder()
        .invoke_handler(tauri::generate_handler![
            super::get_server_updater_state,
            super::set_server_updater_source,
            super::set_server_updater_glob
        ])
        .manage(app_state(&store, data))
        .build(mock_context(noop_assets()))
        .expect("mock app should build")
}

fn create_webview(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
    WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .expect("mock webview should build")
}

fn local_request_url() -> Url {
    let url = if cfg!(any(windows, target_os = "android")) {
        "http://tauri.localhost/"
    } else {
        "tauri://localhost"
    };
    url.parse().expect("local URL should parse")
}

fn invoke_command(
    webview: &WebviewWindow<MockRuntime>,
    command: &str,
    body: serde_json::Value,
) -> Result<tauri::ipc::InvokeResponseBody, serde_json::Value> {
    tauri::test::get_ipc_response(
        webview,
        InvokeRequest {
            cmd: command.into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: local_request_url(),
            body: InvokeBody::Json(body),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
}

#[test]
fn get_server_updater_state_rejects_other_windows() {
    // GIVEN a mock app with the updater state command registered
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store, dir.path());

    // WHEN invoked from the main and settings windows THEN both
    // are rejected before any state is built
    for label in [Window::Main.as_str(), Window::Settings.as_str()] {
        let webview = create_webview(&app, label);
        let response = invoke_command(&webview, "get_server_updater_state", json!({}));
        assert!(response.is_err(), "label {label} should be rejected");
    }

    // AND from the updater window it answers with the default
    // preset preferences
    let webview = create_webview(&app, Window::ServerUpdater.as_str());
    let response = invoke_command(&webview, "get_server_updater_state", json!({}))
        .expect("updater window should be accepted");
    let state: serde_json::Value = response.deserialize().expect("state should deserialize");
    assert_eq!(
        state["preferences"]["source"],
        json!("memospot/memos-builds")
    );
    assert_eq!(state["recoveryRequired"], json!(false));
}

#[test]
fn set_source_and_glob_persist_through_the_store() {
    // GIVEN a mock app and the updater window
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let initial = config.clone();
    let store = ConfigStore::new(config, initial, dir.path().join("memospot.yaml"));
    let app = build_app(store, dir.path());
    let webview = create_webview(&app, Window::ServerUpdater.as_str());

    // WHEN source and glob are set THEN preferences persist
    // immediately and read back through the store snapshot
    let response = invoke_command(
        &webview,
        "set_server_updater_source",
        json!({ "source": "usememos/memos" }),
    )
    .expect("set source");
    let prefs: serde_json::Value = response.deserialize().expect("prefs deserialize");
    assert_eq!(prefs["source"], json!("usememos/memos"));

    let response = invoke_command(
        &webview,
        "set_server_updater_glob",
        json!({ "source": "usememos/memos", "glob": "memos_*_linux_*.tar.gz" }),
    )
    .expect("set glob");
    let prefs: serde_json::Value = response.deserialize().expect("prefs deserialize");
    assert_eq!(prefs["globOverride"], json!("memos_*_linux_*.tar.gz"));

    // AND an invalid source errors without persisting
    let response = invoke_command(
        &webview,
        "set_server_updater_source",
        json!({ "source": "not a slug" }),
    );
    assert!(response.is_err());

    // AND resetting the glob removes the override entry
    let response = invoke_command(
        &webview,
        "set_server_updater_glob",
        json!({ "source": "usememos/memos", "glob": null }),
    )
    .expect("reset glob");
    let prefs: serde_json::Value = response.deserialize().expect("prefs deserialize");
    assert_eq!(prefs["globOverride"], serde_json::Value::Null);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn watcher_ends_only_on_its_own_operation_terminal_state() {
    // GIVEN a session whose previous operation already terminated
    // (paused clock: the watcher's 250ms poll is virtual, so the
    // negative windows below are deterministic, never wall-clock)
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let state = app_state(&store, dir.path());
    state
        .server_updater
        .begin(OperationKind::Install)
        .expect("begin previous");
    state.server_updater.fail("previous failure");
    let app = crate::server_updater::test_support::mock_app(state.clone());

    // WHEN a watcher spawns for the next operation THEN the
    // previous terminal snapshot does not end it
    let captured = state.server_updater.snapshot().operation_id;
    let watcher = tokio::spawn(watch_session(
        app.handle().clone(),
        state.server_updater.clone(),
        captured,
    ));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !watcher.is_finished(),
        "stale terminal snapshot ended the watcher"
    );

    // AND a spawn-failure record (terminal without a begin)
    // does not end it either
    state.server_updater.fail("spawn failure record");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !watcher.is_finished(),
        "spawn-failure record ended the watcher"
    );

    // AND when the watched operation begins THEN the watcher
    // still runs: a begun-but-not-terminal operation must not
    // end it (the terminal half of the predicate)
    state
        .server_updater
        .begin(OperationKind::Install)
        .expect("begin current");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !watcher.is_finished(),
        "begin without a terminal state ended the watcher"
    );

    // AND when that operation terminates THEN the watcher ends
    state
        .server_updater
        .succeed(Some("26.12.0".to_string()), None);
    tokio::time::timeout(std::time::Duration::from_secs(5), watcher)
        .await
        .expect("watcher should end on its operation")
        .expect("watcher task should finish");
}
