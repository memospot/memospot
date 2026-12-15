use crate::cmd;
use crate::i18n;
use crate::runtime_config::{
    ActiveServer, AppState, ConfigStore, RuntimeContext, RuntimePaths, ServerSpawnFailure,
};
use crate::window::{Window, build_main_window};
use config::Config;
use i18n_embed::LanguageLoader;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tauri::ipc::{CallbackFn, InvokeBody, InvokeResponseBody};
use tauri::test::{
    INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;
use url::Url;

fn runtime_context() -> RuntimeContext {
    RuntimeContext {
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
        memos: config::Memos::default(),
    }
}

fn app_state(store: &ConfigStore) -> AppState {
    let maximized = store
        .snapshot()
        .current
        .memospot
        .window
        .maximized
        .unwrap_or_default();
    let runtime = runtime_context();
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

fn build_app(store: ConfigStore) -> App<MockRuntime> {
    mock_builder()
        .invoke_handler(tauri::generate_handler![
            cmd::set_config,
            cmd::normalize_remote_url,
            cmd::ping_memos,
            cmd::get_server_state,
            cmd::get_spawn_failure
        ])
        .manage(app_state(&store))
        .build(mock_context(noop_assets()))
        .expect("mock app should build")
}

fn seed_config_file(config: &Config, path: &Path) {
    tauri::async_runtime::block_on(config.save_to_file(path)).expect("config should save");
}

fn create_webview(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
    WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .expect("mock webview should build")
}

fn local_request_url() -> Url {
    let url = if cfg!(any(windows, target_os = "android")) {
        "https://tauri.localhost"
    } else {
        "tauri://localhost"
    };
    url.parse().expect("local URL should parse")
}

fn invoke_command(
    webview: &WebviewWindow<MockRuntime>,
    command: &str,
    body: Value,
) -> Result<InvokeResponseBody, Value> {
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

fn invoke_set_config(
    webview: &WebviewWindow<MockRuntime>,
    patch: Value,
) -> Result<InvokeResponseBody, Value> {
    invoke_command(webview, "set_config", json!({ "patch": patch }))
}

#[test]
fn ping_memos_rejects_malformed_url_without_panicking() {
    // GIVEN a mock app with the ping command registered
    let dir = TempDir::new().expect("tempdir");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store);
    let webview = create_webview(&app, Window::Main.as_str());

    // WHEN ping_memos receives a URL without a scheme
    let error = invoke_command(
        &webview,
        "ping_memos",
        json!({ "memosUrl": "192.168.1.5:5230", "timeoutMillis": 1000 }),
    )
    .expect_err("malformed URL should be rejected");

    // THEN the stable kind is returned without making a request
    assert_eq!(error, json!("missingScheme"));
}

#[test]
fn normalize_remote_url_returns_the_derived_result() {
    // GIVEN a mock app with the normalize command registered
    let dir = TempDir::new().expect("tempdir");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store);
    let webview = create_webview(&app, Window::Main.as_str());

    // WHEN remote URLs are normalized THEN each whole result matches
    let cases = [
        (
            "https://example.com/memos",
            json!({ "kind": "valid", "url": "https://example.com/memos/" }),
        ),
        ("  ", json!({ "kind": "valid", "url": "" })),
        (
            "192.168.1.5:5230",
            json!({ "kind": "invalid", "reason": "missingScheme" }),
        ),
        (
            "https://user:pass@example.com/",
            json!({ "kind": "invalid", "reason": "credentialsNotAllowed" }),
        ),
    ];
    for (raw_url, expected) in cases {
        let response = invoke_command(
            &webview,
            "normalize_remote_url",
            json!({ "rawUrl": raw_url }),
        )
        .expect("normalize should succeed");
        let result: Value = response.deserialize().expect("result should deserialize");
        assert_eq!(result, expected);
    }
}

#[test]
fn get_server_state_returns_the_startup_target() {
    // GIVEN a mock app with the state command registered
    let dir = TempDir::new().expect("tempdir");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store);
    let webview = create_webview(&app, Window::Main.as_str());

    // WHEN the server state is requested
    let response = invoke_command(&webview, "get_server_state", json!({}))
        .expect("server state should be available");

    // THEN the managed startup target is returned
    let target: Value = response.deserialize().expect("target should deserialize");
    assert_eq!(
        target,
        json!({ "kind": "managed", "url": "http://localhost:5230/" })
    );
}

/// The live locale path: persistence and localization reload,
/// exercised through the real `set_locale` command on a mock app
/// without constructing a full webview application.
///
/// macOS menu construction panics off the main thread (muda requires
/// `MainThreadMarker`), and the mock runtime runs `run_on_main_thread`
/// inline on the calling test thread. The locale refresh therefore
/// catches that construction panic and keeps the menu unset there instead
/// of crashing the test.
#[tokio::test]
async fn set_locale_persists_and_applies_live() {
    let dir = TempDir::new().expect("tempdir");
    let config_file = dir.path().join("memospot.yaml");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, config_file.clone());

    let app = mock_builder()
        .manage(app_state(&store))
        .build(mock_context(noop_assets()))
        .expect("mock app should build");

    let result = cmd::set_locale(app.handle().clone(), app.state::<AppState>(), "es".into())
        .await
        .expect("set_locale should succeed");

    // Locale changes apply live: no restart required.
    assert!(!result.restart_required);

    // The preference is persisted and reflected in the managed store.
    assert_eq!(
        store.snapshot().current.memospot.window.locale.as_deref(),
        Some("es")
    );
    let on_disk: Config = serde_saphyr::from_str(
        &std::fs::read_to_string(&config_file).expect("config file should exist"),
    )
    .expect("on-disk config should parse");
    assert_eq!(on_disk.memospot.window.locale.as_deref(), Some("es"));

    // The backend localization is reloaded live.
    assert_eq!(i18n::LOCALE_LOADER.current_language().to_string(), "es");

    // The application menu was rebuilt, except on macOS where menu
    // construction panics off the main thread under the mock runtime.
    #[cfg(not(target_os = "macos"))]
    assert!(app.menu().is_some());
    #[cfg(target_os = "macos")]
    assert!(app.menu().is_none());
}

fn theme_app(theme: Option<&str>) -> App<MockRuntime> {
    // GIVEN a config with the requested theme value
    let mut config = Config::default();
    config.memospot.window.theme = theme.map(str::to_string);
    let store = ConfigStore::new(config.clone(), config, PathBuf::from("memospot.yaml"));
    mock_builder()
        .manage(app_state(&store))
        .build(mock_context(noop_assets()))
        .expect("mock app should build")
}

#[tokio::test]
async fn get_spawn_failure_returns_recorded_failure() {
    // GIVEN a mock app with no recorded spawn failure
    let dir = TempDir::new().expect("tempdir");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    let app = build_app(store);

    // WHEN the command runs THEN it reports no failure
    assert_eq!(
        cmd::get_spawn_failure(app.state::<AppState>())
            .await
            .expect("get_spawn_failure should succeed"),
        None
    );

    // AND after a failure is recorded THEN the command returns its details
    let failure = ServerSpawnFailure {
        path: "/opt/memos/memos".to_string(),
        error: "spawn failed: permission denied".to_string(),
    };
    *app.state::<AppState>()
        .spawn_failure
        .write()
        .expect("spawn failure lock") = Some(failure.clone());
    assert_eq!(
        cmd::get_spawn_failure(app.state::<AppState>())
            .await
            .expect("get_spawn_failure should succeed"),
        Some(failure)
    );
}

#[tokio::test]
async fn get_theme_maps_missing_and_empty_to_none() {
    // GIVEN configs covering the unset, legacy-empty, and valid boundaries
    // WHEN get_theme is invoked THEN absence normalizes to None for IPC null.
    assert_eq!(
        cmd::get_theme(theme_app(None).state::<AppState>())
            .await
            .expect("get_theme should succeed"),
        None
    );
    // AND legacy empty strings fall through to the frontend fallback.
    assert_eq!(
        cmd::get_theme(theme_app(Some("")).state::<AppState>())
            .await
            .expect("get_theme should succeed"),
        None
    );
    // AND valid themes pass through unchanged.
    assert_eq!(
        cmd::get_theme(theme_app(Some("dark")).state::<AppState>())
            .await
            .expect("get_theme should succeed"),
        Some("dark".to_string())
    );
    assert_eq!(
        cmd::get_theme(theme_app(Some("system")).state::<AppState>())
            .await
            .expect("get_theme should succeed"),
        Some("system".to_string())
    );
}

fn settings_patch(value: &str) -> Value {
    json!([{
        "op": "replace",
        "path": "/memospot/window/theme",
        "value": value,
    }])
}

fn assert_rejected(error: Value) {
    assert_eq!(
        error,
        json!("configuration updates are only accepted from the settings window")
    );
}

#[test]
fn set_config_persists_from_settings_window() {
    // GIVEN a mock app with a settings webview and a seeded config file
    let dir = TempDir::new().expect("tempdir");
    let config_file = dir.path().join("memospot.yaml");
    let config = Config::default();
    seed_config_file(&config, &config_file);
    let store = ConfigStore::new(config.clone(), config, config_file.clone());
    let app = build_app(store);
    let webview = create_webview(&app, Window::Settings.as_str());

    // WHEN the settings window submits a theme update
    let response = invoke_set_config(&webview, settings_patch("dark"))
        .expect("settings update should succeed");

    // THEN the update is reported without a restart and persisted.
    let result: Value = response
        .deserialize()
        .expect("update result should deserialize");
    assert_eq!(result["restart_required"], json!(false));
    let on_disk: Config = serde_saphyr::from_str(
        &std::fs::read_to_string(&config_file).expect("config file should exist"),
    )
    .expect("on-disk config should parse");
    assert_eq!(on_disk.memospot.window.theme.as_deref(), Some("dark"));
}

fn assert_config_update_rejected(label: &str) {
    // GIVEN a mock app with a non-settings webview and a seeded config file
    let dir = TempDir::new().expect("tempdir");
    let config_file = dir.path().join("memospot.yaml");
    let config = Config::default();
    seed_config_file(&config, &config_file);
    let before_file = std::fs::read_to_string(&config_file).expect("config file should exist");
    let store = ConfigStore::new(config.clone(), config, config_file.clone());
    let before_config = store.snapshot().current;
    let app = build_app(store.clone());
    let webview = create_webview(&app, label);

    // WHEN the non-settings window submits a theme update
    let error = match invoke_set_config(&webview, settings_patch("dark")) {
        Ok(_) => panic!("configuration update from `{label}` should be rejected"),
        Err(error) => error,
    };

    // THEN the request is rejected and neither memory nor disk changed.
    assert_rejected(error);
    assert_eq!(*store.snapshot().current, *before_config);
    let after_file =
        std::fs::read_to_string(&config_file).expect("config file should still exist");
    assert_eq!(after_file, before_file);

    // AND removing the file proves rejection does not rewrite it.
    std::fs::remove_file(&config_file).expect("config file should be removable");
    let error = match invoke_set_config(&webview, settings_patch("dark")) {
        Ok(_) => panic!("configuration update from `{label}` should be rejected"),
        Err(error) => error,
    };
    assert_rejected(error);
    assert!(
        !config_file.exists(),
        "rejected update must not rewrite the config file"
    );
}

#[test]
fn set_config_rejects_main_window() {
    assert_config_update_rejected(Window::Main.as_str());
}

#[test]
fn set_config_rejects_cloned_main_window() {
    assert_config_update_rejected("3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f");
}

#[test]
fn build_main_window_fails_without_main_entry() {
    // GIVEN a mock app whose config lists no windows
    let dir = TempDir::new().expect("tempdir");
    let config_file = dir.path().join("memospot.yaml");
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, config_file);
    let app = build_app(store);

    // WHEN the main window is built THEN a descriptive error names `main`
    let error = build_main_window(app.handle()).expect_err("missing main config should fail");
    assert!(
        error.to_string().contains(Window::Main.as_str()),
        "error should name the missing main window: {error}"
    );
}
