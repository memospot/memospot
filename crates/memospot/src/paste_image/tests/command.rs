use super::super::*;
use super::support::*;
use serde_json::json;
use std::sync::{Arc, RwLock};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;

fn mock_state(store: &crate::runtime_config::ConfigStore) -> AppState {
    use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
    use config::Config;
    use std::path::PathBuf;

    let maximized = store
        .snapshot()
        .current
        .memospot
        .window
        .maximized
        .unwrap_or_default();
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
            target: crate::remote::ServerTarget::Managed {
                url: "http://localhost:5230/".into(),
            },
            user_agent: "test".into(),
        },
        memos: Config::default().memos,
    };
    AppState {
        runtime: runtime.clone(),
        managed_memos_server: crate::managed_server::ManagedMemosServer::system(PathBuf::new())
            .bind(runtime),
        config: store.clone(),
        memos_version: Arc::new(RwLock::new(None)),
        spawn_failure: Arc::new(RwLock::new(None)),
        zoom_level: Arc::new(RwLock::new(1.0)),
        window_states: crate::window_state::WindowStateQueue::new(store.clone(), maximized),
        paste: crate::paste_image::PasteImageState::default(),
    }
}

#[tokio::test]
async fn rejected_request_answers_generic_error_without_clipboard_access() {
    // GIVEN a mock app with the paste command and a stored page-load token
    let dir = TempDir::new().expect("tempdir");
    let config = config::Config::default();
    let store = crate::runtime_config::ConfigStore::new(
        config,
        config::Config::default(),
        dir.path().join("memospot.yaml"),
    );
    let state = mock_state(&store);
    state.paste.store_token("main", NONCE.to_string(), 1);
    let app = mock_builder()
        .invoke_handler(tauri::generate_handler![super::super::request_paste_image])
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app should build");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("mock webview should build");
    let _app: App<MockRuntime> = app;

    // WHEN a request arrives without an Origin header
    let local = if cfg!(any(windows, target_os = "android")) {
        "https://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    let error = get_ipc_response(
        &webview,
        InvokeRequest {
            cmd: "request_paste_image".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: local.parse().expect("local URL"),
            body: InvokeBody::Json(json!({ "pasteAtMs": 1_000, "nonce": NONCE })),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .expect_err("request without origin should be rejected");

    // THEN the page sees only the generic rejection
    assert_eq!(error, json!(REJECT_MESSAGE));
    let _window: WebviewWindow<MockRuntime> = webview;
}
