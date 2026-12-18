use super::super::*;
use super::support::*;
use serde_json::json;
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{App, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;

fn mock_state(store: &crate::runtime_config::ConfigStore) -> AppState {
    crate::runtime_config::test_support::app_state(store, std::path::Path::new(""))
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
