//! Command label-gate coverage.

use super::*;
use crate::runtime_config::ConfigStore;
use crate::runtime_config::test_support::app_state;
use serde_json::json;
use tauri::Manager;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;
use url::Url;

fn build_app(store: ConfigStore, data: &std::path::Path) -> App<MockRuntime> {
    mock_builder()
        .invoke_handler(tauri::generate_handler![
            super::open_backup_manager,
            super::get_backup_manager_state,
            super::list_backups,
            super::restore_backup,
            super::cancel_backup_operation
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
    get_ipc_response(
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
fn manager_commands_reject_other_windows() {
    // GIVEN a mock app with the manager commands registered
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store, dir.path());

    // WHEN invoked from the main and settings windows THEN the
    // state command is rejected before any state is built
    for label in [
        crate::window::Window::Main.as_str(),
        crate::window::Window::Settings.as_str(),
    ] {
        let webview = create_webview(&app, label);
        assert!(invoke_command(&webview, "get_backup_manager_state", json!({})).is_err());
        assert!(invoke_command(&webview, "list_backups", json!({})).is_err());
    }

    // AND from the manager window the state answers
    let webview = create_webview(&app, crate::window::Window::BackupManager.as_str());
    let response = invoke_command(&webview, "get_backup_manager_state", json!({}))
        .expect("manager window accepted");
    let state: serde_json::Value = response.deserialize().expect("state should deserialize");
    assert_eq!(state["recoveryRequired"], json!(false));
    assert_eq!(state["disabledReason"], serde_json::Value::Null);

    // AND the empty backups directory lists empty
    let response = invoke_command(&webview, "list_backups", json!({})).expect("list answers");
    let entries: serde_json::Value = response.deserialize().expect("entries deserialize");
    assert_eq!(entries, json!([]));
}

#[test]
fn restore_listing_failure_is_a_typed_rejection_without_a_session_claim() {
    // GIVEN a backups path that is a regular file, so listing
    // fails with a non-missing IO error
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store, dir.path());
    std::fs::write(dir.path().join("backups"), b"not a directory").expect("backups file");
    let before = app
        .state::<crate::runtime_config::AppState>()
        .backup_manager
        .snapshot()
        .operation_id;

    // WHEN restore is invoked from the manager window THEN it
    // is rejected at the command seam and no operation was
    // claimed (no watcher can leak on a claim that never ran)
    let webview = create_webview(&app, crate::window::Window::BackupManager.as_str());
    let response = invoke_command(
        &webview,
        "restore_backup",
        json!({ "backupId": "paired-x" }),
    );
    assert!(response.is_err(), "listing failure should reject");
    let after = app
        .state::<crate::runtime_config::AppState>()
        .backup_manager
        .snapshot()
        .operation_id;
    assert_eq!(after, before);
}

#[test]
fn open_backup_manager_only_from_settings_or_updater() {
    // GIVEN a mock app with the opener registered
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store, dir.path());

    // WHEN opened from main or the manager window itself THEN rejected
    for label in [
        crate::window::Window::Main.as_str(),
        crate::window::Window::BackupManager.as_str(),
    ] {
        let webview = create_webview(&app, label);
        assert!(
            invoke_command(&webview, "open_backup_manager", json!({})).is_err(),
            "label {label} should be rejected"
        );
    }

    // AND from settings and the updater it is accepted (window
    // construction itself is fire-and-forget inside the opener;
    // the label gate is the behavior under test)
    for label in [
        crate::window::Window::Settings.as_str(),
        crate::window::Window::ServerUpdater.as_str(),
    ] {
        let webview = create_webview(&app, label);
        assert!(
            invoke_command(&webview, "open_backup_manager", json!({})).is_ok(),
            "label {label} should be accepted"
        );
    }
}
