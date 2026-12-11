mod configuration_state_tests {
    use crate::cmd;
    use crate::i18n;
    use crate::runtime_config::{
        ActiveServer, AppState, ConfigStore, RuntimeContext, RuntimePaths,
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
                memospot_bin: PathBuf::new(),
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
            managed_memos_server: crate::managed_server::ManagedMemosServer::system(
                PathBuf::new(),
            )
            .bind(runtime),
            config: store.clone(),
            memos_version: Arc::new(RwLock::new(None)),
            zoom_level: Arc::new(RwLock::new(1.0)),
            window_states: crate::window_state::WindowStateQueue::new(store.clone(), maximized),
            paste: crate::runtime_config::PasteImageState::default(),
        }
    }

    fn build_app(store: ConfigStore) -> App<MockRuntime> {
        mock_builder()
            .invoke_handler(tauri::generate_handler![
                cmd::set_config,
                cmd::normalize_remote_url,
                cmd::ping_memos,
                cmd::get_server_state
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

        let result =
            cmd::set_locale(app.handle().clone(), app.state::<AppState>(), "es".into())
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
        let before_file =
            std::fs::read_to_string(&config_file).expect("config file should exist");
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
        let error =
            build_main_window(app.handle()).expect_err("missing main config should fail");
        assert!(
            error.to_string().contains(Window::Main.as_str()),
            "error should name the missing main window: {error}"
        );
    }
}

mod i18n_tests {
    use crate::i18n::resolve_supported_locale;
    use i18n_embed::unic_langid::LanguageIdentifier;

    fn lang(value: &str) -> LanguageIdentifier {
        value.parse().expect("test locale should be valid")
    }

    fn available_locales() -> Vec<LanguageIdentifier> {
        vec![
            lang("en"),
            lang("es"),
            lang("de-DE"),
            lang("fr-FR"),
            lang("ja-JP"),
            lang("pt-BR"),
            lang("ru-RU"),
            lang("zh-Hans"),
            lang("zh-Hant"),
        ]
    }

    #[test]
    fn resolve_supported_locale_normalizes_underscore_tags() {
        let available = available_locales();
        let resolved = resolve_supported_locale("pt_BR", &available);

        assert_eq!(resolved, Some(lang("pt-BR")));
    }

    #[test]
    fn resolve_supported_locale_maps_zh_hk_to_zh_hant() {
        let available = available_locales();
        let resolved = resolve_supported_locale("zh-HK", &available);

        assert_eq!(resolved, Some(lang("zh-Hant")));
    }

    #[test]
    fn resolve_supported_locale_falls_back_to_same_language_family() {
        let available = available_locales();
        let resolved = resolve_supported_locale("es-MX", &available);

        assert_eq!(resolved, Some(lang("es")));
    }

    #[test]
    fn resolve_supported_locale_returns_none_for_unavailable_language() {
        let available = available_locales();
        let resolved = resolve_supported_locale("it-IT", &available);

        assert_eq!(resolved, None);
    }
}

mod memos_tests {
    use crate::memos_api::{ping_api, query_version};

    /// The readiness probe fails fast against a refused connection.
    ///
    /// This is the [`None`] precondition of the version handoff: an
    /// unreachable server yields `Err` here, so `wait_api_ready` keeps
    /// polling until its timeout and then delivers [`None`]. The full
    /// 15-second timeout path is deliberately not exercised in tests.
    #[tokio::test]
    async fn query_version_fails_against_refused_connection() {
        // GIVEN a port nothing listens on, so the probe is refused
        // immediately instead of timing out.
        let url = url::Url::parse("http://127.0.0.1:1/").expect("test URL");

        // WHEN the version is queried THEN the probe reports failure.
        let result = query_version(&url).await;

        // THEN the handoff precondition holds: no version to deliver.
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn ping_api_returns_false_against_refused_connection() {
        // GIVEN a port nothing listens on
        let url = url::Url::parse("http://127.0.0.1:1/").expect("test URL");

        // WHEN the API is pinged THEN it reports not ready without panicking
        assert!(!ping_api(&url, 1_000, "").await);
    }
}

mod event_dispatch_tests {
    use crate::event::{
        EventEffects, WindowEventKind, dispatch_menu_event, dispatch_shortcut,
        dispatch_window_event,
    };
    use crate::menu::MainMenu;
    use crate::remote::{RemoteUrlErrorKind, ServerTarget};
    use crate::runtime_config::{
        ActiveServer, AppState, ConfigStore, PasteImageState, RuntimeContext, RuntimePaths,
    };
    use config::Config;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, RwLock};
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use tauri::{RunEvent, WebviewWindowBuilder};
    use tempfile::TempDir;
    use url::Url;

    /// Recording [`EventEffects`] adapter: supplies the main-window
    /// answers a case needs and journals every effect in call order.
    struct RecordingEffects {
        journal: Mutex<Vec<String>>,
        has_main_window: bool,
        main_title: String,
        main_url: Option<Url>,
        menu_visible: Option<bool>,
        downloads: Result<PathBuf, String>,
        reload_target: Option<Url>,
        open_url_fails: bool,
        open_path_fails: bool,
        rebuild_menu_fails: bool,
    }

    impl Default for RecordingEffects {
        fn default() -> Self {
            Self {
                journal: Mutex::new(Vec::new()),
                has_main_window: true,
                main_title: "Memospot".to_string(),
                main_url: None,
                menu_visible: None,
                downloads: Ok(PathBuf::from("home").join("test").join("Downloads")),
                reload_target: None,
                open_url_fails: false,
                open_path_fails: false,
                rebuild_menu_fails: false,
            }
        }
    }

    impl RecordingEffects {
        fn record(&self, entry: String) {
            self.journal.lock().expect("journal lock").push(entry);
        }

        fn journal(&self) -> Vec<String> {
            self.journal.lock().expect("journal lock").clone()
        }
    }

    impl EventEffects for RecordingEffects {
        fn has_main_window(&self) -> bool {
            self.has_main_window
        }

        fn main_window_title(&self) -> String {
            self.main_title.clone()
        }

        fn main_window_url(&self) -> Option<Url> {
            self.main_url.clone()
        }

        fn main_menu_visible(&self) -> Option<bool> {
            self.menu_visible
        }

        fn downloads_dir(&self) -> Result<PathBuf, String> {
            self.downloads.clone()
        }

        fn reload_url(&self) -> Option<Url> {
            self.reload_target.clone()
        }

        fn set_zoom(&self, zoom: f64) {
            self.record(format!("set_zoom:{zoom}"));
        }

        fn open_settings(&self) {
            self.record("open_settings".to_string());
        }

        fn open_main_clone(&self, title: String) {
            self.record(format!("open_clone:{title}"));
        }

        fn open_url(&self, url: &str) -> anyhow::Result<()> {
            self.record(format!("open_url:{url}"));
            if self.open_url_fails {
                anyhow::bail!("open failed");
            }
            Ok(())
        }

        fn open_path(&self, path: &str) -> anyhow::Result<()> {
            self.record(format!("open_path:{path}"));
            if self.open_path_fails {
                anyhow::bail!("open failed");
            }
            Ok(())
        }

        fn check_for_updates(&self) {
            self.record("check_updates".to_string());
        }

        fn exit(&self, exit_code: i32) {
            self.record(format!("exit:{exit_code}"));
        }

        #[cfg(any(debug_assertions, feature = "devtools"))]
        fn open_devtools(&self) {
            self.record("devtools".to_string());
        }

        fn set_main_menu_visible(&self, is_visible: bool) {
            self.record(format!("set_menu_visible:{is_visible}"));
        }

        fn navigate_main(&self, url: Url) {
            self.record(format!("navigate:{url}"));
        }

        fn rebuild_menu(&self) -> anyhow::Result<()> {
            self.record("rebuild_menu".to_string());
            if self.rebuild_menu_fails {
                anyhow::bail!("rebuild failed");
            }
            Ok(())
        }

        fn persist_main_window_state(&self) {
            self.record("persist_main_window_state".to_string());
        }

        fn close_other_windows(&self) {
            self.record("close_other_windows".to_string());
        }

        #[cfg(target_os = "linux")]
        fn forward_dropped_files(&self, label: &str, paths: Vec<PathBuf>) {
            let joined = paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(",");
            self.record(format!("forward_drop:{label}:{joined}"));
        }
    }

    fn event_state(dir: &TempDir) -> AppState {
        let config = Config::default();
        let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
        let runtime = RuntimeContext {
            paths: RuntimePaths {
                memos_bin: PathBuf::new(),
                memos_data: PathBuf::new(),
                memos_db_file: PathBuf::new(),
                memospot_bin: PathBuf::new(),
                memospot_config_file: PathBuf::new(),
                memospot_cwd: PathBuf::new(),
                memospot_data: dir.path().join("memospot-data"),
            },
            active_server: ActiveServer {
                target: ServerTarget::Managed {
                    url: "http://localhost:5230/".into(),
                },
                user_agent: "test".into(),
            },
            memos: config::Memos::default(),
        };
        AppState {
            runtime: runtime.clone(),
            managed_memos_server: crate::managed_server::ManagedMemosServer::system(
                dir.path().join("memospot-data"),
            )
            .bind(runtime),
            config: store.clone(),
            memos_version: Arc::new(RwLock::new(None)),
            zoom_level: Arc::new(RwLock::new(1.0)),
            window_states: crate::window_state::WindowStateQueue::new(store, false),
            paste: PasteImageState::default(),
        }
    }

    fn zoom_level(state: &AppState) -> f64 {
        *state.zoom_level.read().expect("zoom lock")
    }

    fn set_initial_zoom(state: &AppState, zoom: f64) {
        *state.zoom_level.write().expect("zoom lock") = zoom;
    }

    fn url(value: &str) -> Url {
        value.parse().expect("test URL should parse")
    }

    fn dispatch_menu(
        state: &AppState,
        effects: &RecordingEffects,
        action: MainMenu,
        package_version: &str,
    ) -> anyhow::Result<()> {
        let version: semver::Version =
            package_version.parse().expect("test version should parse");
        dispatch_menu_event(state, effects, &action.id().0, &version)
    }

    #[test]
    fn shortcut_zoom_steps_clamps_and_resets() {
        // GIVEN a remembered zoom level
        // WHEN a zoom shortcut payload is dispatched
        // THEN the level steps by 0.1, clamps to [0.2, 5.0], or resets
        // to 1.0, and the applied level matches the remembered level.
        let cases = [
            ("\"zoom_in\"", 1.0, 1.1, "set_zoom:1.1"),
            ("\"zoom_out\"", 1.0, 0.9, "set_zoom:0.9"),
            ("\"zoom_in\"", 5.0, 5.0, "set_zoom:5"),
            ("\"zoom_in\"", 4.95, 5.0, "set_zoom:5"),
            ("\"zoom_out\"", 0.2, 0.2, "set_zoom:0.2"),
            ("\"zoom_out\"", 0.25, 0.2, "set_zoom:0.2"),
            ("\"reset_zoom\"", 2.5, 1.0, "set_zoom:1"),
        ];
        for (payload, start, expected_level, expected_entry) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            set_initial_zoom(&state, start);
            let effects = RecordingEffects::default();

            dispatch_shortcut(&state, &effects, payload);

            assert_eq!(effects.journal(), vec![expected_entry.to_string()]);
            assert_eq!(zoom_level(&state), expected_level);
        }
    }

    #[test]
    fn menu_zoom_actions_step_and_reset() {
        // GIVEN a remembered zoom level WHEN a zoom menu action is
        // chosen THEN it applies through the same stepping as shortcuts.
        let cases = [
            (MainMenu::ViewZoomIn, 1.0, 1.1),
            (MainMenu::ViewZoomOut, 1.0, 0.9),
            (MainMenu::ViewResetZoom, 3.0, 1.0),
        ];
        for (action, start, expected_level) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            set_initial_zoom(&state, start);
            let effects = RecordingEffects::default();

            dispatch_menu(&state, &effects, action, "1.0.5")
                .expect("zoom action should succeed");

            assert_eq!(
                effects.journal(),
                vec![format!("set_zoom:{expected_level}")]
            );
            assert_eq!(zoom_level(&state), expected_level);
        }
    }

    #[test]
    fn shortcut_payloads_dispatch_their_actions() {
        // GIVEN shortcut payloads WHEN they are dispatched
        // THEN each known command performs its action and unknown or
        // malformed payloads perform nothing.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();
        dispatch_shortcut(&state, &effects, "\"open_settings\"");
        assert_eq!(effects.journal(), vec!["open_settings".to_string()]);

        for payload in ["\"bogus\"", "not json", "123", ""] {
            let effects = RecordingEffects::default();
            dispatch_shortcut(&state, &effects, payload);
            assert_eq!(effects.journal(), Vec::<String>::new());
            assert_eq!(zoom_level(&state), 1.0);
        }
    }

    #[test]
    fn toggle_menu_bar_inverts_visibility() {
        // GIVEN a main menu bar that is shown, hidden, or not reported
        // WHEN the toggle runs through shortcut or menu
        // THEN visibility inverts, and an unreported state is a no-op.
        let cases: [(Option<bool>, Vec<String>); 3] = [
            (Some(true), vec!["set_menu_visible:false".to_string()]),
            (Some(false), vec!["set_menu_visible:true".to_string()]),
            (None, Vec::new()),
        ];
        for (visible, expected) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            let effects = RecordingEffects {
                menu_visible: visible,
                ..Default::default()
            };

            dispatch_shortcut(&state, &effects, "\"toggle_menu_bar\"");

            assert_eq!(effects.journal(), expected);
        }

        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects {
            menu_visible: Some(true),
            ..Default::default()
        };
        dispatch_menu(&state, &effects, MainMenu::ViewToggleMenuBar, "1.0.5")
            .expect("toggle action should succeed");
        assert_eq!(effects.journal(), vec!["set_menu_visible:false"]);
    }

    #[test]
    fn menu_app_actions_perform_their_function() {
        // GIVEN each app/view menu action WHEN it is chosen
        // THEN its observable effect runs exactly once.
        let cases = [
            (MainMenu::AppSettings, "open_settings"),
            (MainMenu::AppQuit, "exit:0"),
            (MainMenu::AppUpdate, "check_updates"),
            (MainMenu::ViewNewWindow, "open_clone:Memospot"),
        ];
        for (action, expected) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            let effects = RecordingEffects::default();

            dispatch_menu(&state, &effects, action, "1.0.5")
                .expect("menu action should succeed");

            assert_eq!(effects.journal(), vec![expected.to_string()]);
        }
    }

    #[test]
    fn menu_help_actions_open_the_expected_links() {
        // GIVEN a known Memos version WHEN a help action is chosen
        // THEN the matching page opens in the browser, with the Memos
        // changelog version dotted-to-dashed.
        let cases = [
            (
                MainMenu::HelpMemospotDocumentation,
                "open_url:https://memospot.github.io/",
            ),
            (
                MainMenu::HelpMemospotReportIssue,
                "open_url:https://github.com/memospot/memospot/issues/new",
            ),
            (
                MainMenu::HelpMemosDocumentation,
                "open_url:https://usememos.com/docs",
            ),
            (
                MainMenu::HelpMemosReleaseNotes,
                "open_url:https://www.usememos.com/changelog/0-24-1",
            ),
        ];
        for (action, expected) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            *state.memos_version.write().expect("version lock") = Some("0.24.1".to_string());
            let effects = RecordingEffects::default();

            dispatch_menu(&state, &effects, action, "1.0.5")
                .expect("help action should succeed");

            assert_eq!(effects.journal(), vec![expected.to_string()]);
        }

        // AND an unknown Memos version still builds the changelog URL.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::HelpMemosReleaseNotes, "1.0.5")
            .expect("help action should succeed");
        assert_eq!(
            effects.journal(),
            vec!["open_url:https://www.usememos.com/changelog/".to_string()]
        );
    }

    #[test]
    fn memospot_release_notes_action_links_by_version_kind() {
        // GIVEN a stable or prerelease package version WHEN the
        // release-notes action is chosen THEN stable versions link to
        // their tag and prereleases to the releases page, never a 404.
        let cases = [
            (
                "1.0.5",
                "open_url:https://github.com/memospot/memospot/releases/tag/v1.0.5",
            ),
            (
                "1.0.6-nightly.20261203.42",
                "open_url:https://github.com/memospot/memospot/releases",
            ),
            (
                "1.0.6-beta.1",
                "open_url:https://github.com/memospot/memospot/releases",
            ),
        ];
        for (package_version, expected) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            let effects = RecordingEffects::default();

            dispatch_menu(
                &state,
                &effects,
                MainMenu::HelpMemospotReleaseNotes,
                package_version,
            )
            .expect("release-notes action should succeed");

            assert_eq!(effects.journal(), vec![expected.to_string()]);
        }
    }

    #[test]
    fn menu_browse_actions_open_the_expected_locations() {
        // GIVEN the data and downloads locations WHEN browse actions
        // run THEN each opens its location, and an unresolvable
        // downloads directory only logs instead of failing.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::AppBrowseDataDirectory, "1.0.5")
            .expect("browse data should succeed");
        assert_eq!(
            effects.journal(),
            vec![format!(
                "open_url:{}",
                dir.path().join("memospot-data").display()
            )]
        );

        let effects = RecordingEffects::default();
        dispatch_menu(
            &state,
            &effects,
            MainMenu::AppBrowseDownloadsDirectory,
            "1.0.5",
        )
        .expect("browse downloads should succeed");
        assert_eq!(
            effects.journal(),
            vec![format!(
                "open_path:{}",
                PathBuf::from("home")
                    .join("test")
                    .join("Downloads")
                    .display()
            )]
        );

        let effects = RecordingEffects {
            downloads: Err("no home directory".to_string()),
            ..Default::default()
        };
        dispatch_menu(
            &state,
            &effects,
            MainMenu::AppBrowseDownloadsDirectory,
            "1.0.5",
        )
        .expect("unresolvable downloads should not fail the action");
        assert_eq!(effects.journal(), Vec::<String>::new());
    }

    #[test]
    fn menu_open_in_browser_prefers_window_url_then_startup_target() {
        // GIVEN a main-window address, only a startup target, or
        // neither WHEN open-in-browser runs THEN the first available
        // address opens, and having none is a quiet success.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);

        let effects = RecordingEffects {
            main_url: Some(url("https://example.com/notes/1")),
            ..Default::default()
        };
        dispatch_menu(&state, &effects, MainMenu::AppOpenInBrowser, "1.0.5")
            .expect("open in browser should succeed");
        assert_eq!(
            effects.journal(),
            vec!["open_url:https://example.com/notes/1".to_string()]
        );

        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::AppOpenInBrowser, "1.0.5")
            .expect("open in browser should succeed");
        assert_eq!(
            effects.journal(),
            vec!["open_url:http://localhost:5230/".to_string()]
        );

        let mut state = event_state(&dir);
        state.runtime.active_server.target = ServerTarget::Invalid {
            display: "invalid".to_string(),
            reason: RemoteUrlErrorKind::MissingScheme,
        };
        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::AppOpenInBrowser, "1.0.5")
            .expect("open in browser without an address should succeed");
        assert_eq!(effects.journal(), Vec::<String>::new());
    }

    #[test]
    fn menu_refresh_navigates_to_root_and_reload_rebuilds_first() {
        // GIVEN a deep main-window address WHEN refresh runs THEN it
        // navigates to the server root.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects {
            main_url: Some(url("https://example.com/deep/page?tab=1")),
            ..Default::default()
        };
        dispatch_menu(&state, &effects, MainMenu::ViewRefresh, "1.0.5")
            .expect("refresh should succeed");
        assert_eq!(
            effects.journal(),
            vec!["navigate:https://example.com/?tab=1".to_string()]
        );

        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::ViewRefresh, "1.0.5")
            .expect("refresh without an address should succeed");
        assert_eq!(effects.journal(), Vec::<String>::new());

        // AND reload rebuilds the menu before navigating, stops on a
        // rebuild failure, and still rebuilds when it has no target.
        let effects = RecordingEffects {
            reload_target: Some(url("tauri://localhost")),
            ..Default::default()
        };
        dispatch_menu(&state, &effects, MainMenu::ViewReload, "1.0.5")
            .expect("reload should succeed");
        assert_eq!(
            effects.journal(),
            vec![
                "rebuild_menu".to_string(),
                "navigate:tauri://localhost".to_string()
            ]
        );

        let effects = RecordingEffects {
            reload_target: Some(url("tauri://localhost")),
            rebuild_menu_fails: true,
            ..Default::default()
        };
        let result = dispatch_menu(&state, &effects, MainMenu::ViewReload, "1.0.5");
        assert!(result.is_err());
        assert_eq!(effects.journal(), vec!["rebuild_menu".to_string()]);

        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::ViewReload, "1.0.5")
            .expect("reload without a target should succeed");
        assert_eq!(effects.journal(), vec!["rebuild_menu".to_string()]);
    }

    #[test]
    fn menu_opener_failures_propagate_except_for_help_links() {
        // GIVEN an opener that fails WHEN browse and help actions run
        // THEN browse/open-in-browser failures surface to the caller
        // while help links keep their fire-and-forget handling.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);

        let effects = RecordingEffects {
            open_url_fails: true,
            ..Default::default()
        };
        let result = dispatch_menu(&state, &effects, MainMenu::AppBrowseDataDirectory, "1.0.5");
        assert!(result.is_err());
        assert_eq!(
            effects.journal(),
            vec![format!(
                "open_url:{}",
                dir.path().join("memospot-data").display()
            )]
        );

        let effects = RecordingEffects {
            open_url_fails: true,
            main_url: Some(url("https://example.com/notes/1")),
            ..Default::default()
        };
        let result = dispatch_menu(&state, &effects, MainMenu::AppOpenInBrowser, "1.0.5");
        assert!(result.is_err());
        assert_eq!(
            effects.journal(),
            vec!["open_url:https://example.com/notes/1".to_string()]
        );

        let effects = RecordingEffects {
            open_path_fails: true,
            ..Default::default()
        };
        let result = dispatch_menu(
            &state,
            &effects,
            MainMenu::AppBrowseDownloadsDirectory,
            "1.0.5",
        );
        assert!(result.is_err());
        assert_eq!(
            effects.journal(),
            vec![format!(
                "open_path:{}",
                PathBuf::from("home")
                    .join("test")
                    .join("Downloads")
                    .display()
            )]
        );

        let effects = RecordingEffects {
            open_url_fails: true,
            ..Default::default()
        };
        dispatch_menu(
            &state,
            &effects,
            MainMenu::HelpMemospotDocumentation,
            "1.0.5",
        )
        .expect("help links should ignore opener failures");
        assert_eq!(
            effects.journal(),
            vec!["open_url:https://memospot.github.io/".to_string()]
        );
    }

    #[test]
    fn menu_dispatch_rejects_unknown_malformed_and_windowless_events() {
        // GIVEN unknown, malformed, and windowless menu events WHEN
        // they are dispatched THEN they fail without any effect, while
        // submenu entries are quiet successes.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let version: semver::Version = "1.0.5".parse().expect("test version should parse");

        for event_id in ["9999", "menu"] {
            let effects = RecordingEffects::default();
            let result = dispatch_menu_event(&state, &effects, event_id, &version);
            assert!(result.is_err());
            assert_eq!(effects.journal(), Vec::<String>::new());
        }

        let effects = RecordingEffects {
            has_main_window: false,
            ..Default::default()
        };
        let result = dispatch_menu(&state, &effects, MainMenu::ViewZoomIn, "1.0.5");
        assert!(result.is_err());
        assert_eq!(effects.journal(), Vec::<String>::new());
        assert_eq!(zoom_level(&state), 1.0);

        for action in [
            MainMenu::App,
            MainMenu::View,
            MainMenu::Window,
            MainMenu::Help,
            MainMenu::HelpMemospotVersion,
            MainMenu::HelpMemosVersion,
        ] {
            let effects = RecordingEffects::default();
            dispatch_menu(&state, &effects, action, "1.0.5")
                .expect("submenu entries should succeed quietly");
            assert_eq!(effects.journal(), Vec::<String>::new());
        }

        let effects = RecordingEffects::default();
        dispatch_menu(&state, &effects, MainMenu::ViewDevTools, "1.0.5")
            .expect("devtools action should succeed");
        #[cfg(any(debug_assertions, feature = "devtools"))]
        assert_eq!(effects.journal(), vec!["devtools".to_string()]);
        #[cfg(not(any(debug_assertions, feature = "devtools")))]
        assert_eq!(effects.journal(), Vec::<String>::new());
    }

    #[test]
    fn destroyed_window_forgets_only_its_paste_token() {
        // GIVEN paste tokens for the main window and a clone WHEN a
        // window is destroyed THEN only its token is forgotten.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let clone_label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
        state.paste.store_token("main", "main-nonce".to_string(), 1);
        state
            .paste
            .store_token(clone_label, "clone-nonce".to_string(), 2);
        let effects = RecordingEffects::default();

        dispatch_window_event(&state, &effects, clone_label, &WindowEventKind::Destroyed);

        assert_eq!(state.paste.token_for(clone_label), None);
        assert_eq!(
            state.paste.token_for("main"),
            Some(("main-nonce".to_string(), 1))
        );
        assert_eq!(effects.journal(), Vec::<String>::new());

        dispatch_window_event(&state, &effects, "main", &WindowEventKind::Destroyed);
        assert_eq!(state.paste.token_for("main"), None);
    }

    #[test]
    fn main_window_geometry_and_close_events_route_by_label() {
        // GIVEN window events on main, settings, and clone labels
        // WHEN they are dispatched THEN geometry persists and other
        // windows close only for the main window.
        let clone_label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
        let cases: [(&str, WindowEventKind, Vec<String>); 8] = [
            (
                "main",
                WindowEventKind::Resized,
                vec!["persist_main_window_state".to_string()],
            ),
            (
                "main",
                WindowEventKind::Moved,
                vec!["persist_main_window_state".to_string()],
            ),
            ("settings", WindowEventKind::Resized, Vec::new()),
            (clone_label, WindowEventKind::Moved, Vec::new()),
            ("main", WindowEventKind::Other, Vec::new()),
            (
                "main",
                WindowEventKind::CloseRequested,
                vec!["close_other_windows".to_string()],
            ),
            ("settings", WindowEventKind::CloseRequested, Vec::new()),
            (clone_label, WindowEventKind::CloseRequested, Vec::new()),
        ];
        for (label, event, expected) in cases {
            let dir = TempDir::new().expect("tempdir");
            let state = event_state(&dir);
            let effects = RecordingEffects::default();

            dispatch_window_event(&state, &effects, label, &event);

            assert_eq!(effects.journal(), expected);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_file_drop_forwards_before_label_classification() {
        // GIVEN a file drop on a clone window WHEN it is dispatched
        // THEN the drop forwards to that window's page even though
        // clone labels need no further handling.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();
        let label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
        let event = WindowEventKind::DragDrop(vec![
            PathBuf::from("/tmp/cat.png"),
            PathBuf::from("/tmp/notes.md"),
        ]);

        dispatch_window_event(&state, &effects, label, &event);

        assert_eq!(
            effects.journal(),
            vec![format!("forward_drop:{label}:/tmp/cat.png,/tmp/notes.md")]
        );
    }

    #[test]
    fn tauri_zoom_paths_apply_through_mock_runtime() {
        // GIVEN a mock app with main and clone windows WHEN the
        // production zoom entry points run THEN the remembered level
        // follows each step and reset.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let app = mock_builder()
            .manage(state.clone())
            .build(mock_context(noop_assets()))
            .expect("mock app should build");
        let _main_window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock main window should build");
        let _clone_window = WebviewWindowBuilder::new(
            &app,
            "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f",
            Default::default(),
        )
        .build()
        .expect("mock clone window should build");

        crate::event::zoom_by(app.handle(), crate::event::ZOOM_STEP);
        assert_eq!(zoom_level(&state), 1.1);

        crate::event::handle_shortcut_event(app.handle(), "\"zoom_out\"");
        assert_eq!(zoom_level(&state), 1.0);

        crate::event::handle_shortcut_event(app.handle(), "\"zoom_in\"");
        crate::event::reset_zoom(app.handle());
        assert_eq!(zoom_level(&state), 1.0);
    }

    #[test]
    fn tauri_run_events_apply_through_mock_runtime() {
        // GIVEN a mock app with a main window WHEN a menu zoom event
        // arrives through the run-event entry THEN zoom steps.
        // Window run events cannot join this test: Tauri's
        // non-exhaustive struct variant cannot be constructed outside
        // the tauri crate, so window routing is covered at the
        // dispatch seam instead.
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let app = mock_builder()
            .manage(state.clone())
            .build(mock_context(noop_assets()))
            .expect("mock app should build");
        let _main_window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock main window should build");

        crate::event::handle_run_events(
            app.handle(),
            RunEvent::MenuEvent(tauri::menu::MenuEvent {
                id: MainMenu::ViewZoomIn.id(),
            }),
        );
        assert_eq!(zoom_level(&state), 1.1);
    }
}

mod managed_server_tests {
    use crate::managed_server::{
        BoundManagedMemosServer, ManagedMemosServer, MigrationPort, PingPort, PortFuture,
        ProcessPort, SpawnSpec,
    };
    use crate::remote::ServerTarget;
    use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
    use config::{Config, Memos};
    use sea_orm::{ConnectionTrait, DbBackend, Statement};
    use std::collections::{HashMap, VecDeque};
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use url::Url;

    #[derive(Clone)]
    struct CapturedSpawn {
        program: String,
        envs: HashMap<String, String>,
        cwd: PathBuf,
        stream_logs: bool,
    }

    #[derive(Default)]
    pub(super) struct FakeState {
        journal: Mutex<Vec<String>>,
        spawn_results: Mutex<VecDeque<anyhow::Result<u32>>>,
        specs: Mutex<Vec<CapturedSpawn>>,
        pid_file_to_observe: Mutex<Option<PathBuf>>,
        pid_existed_during_wait: Mutex<Option<bool>>,
        pub(super) config_file_to_observe: Mutex<Option<PathBuf>>,
        pub(super) config_during_kill_children: Mutex<Option<Option<String>>>,
        spawn_gate: Mutex<Option<Arc<std::sync::Barrier>>>,
        spawn_started: tokio::sync::Notify,
        migrate_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
        migrate_started: tokio::sync::Notify,
        migrate_panics: Mutex<bool>,
        wait_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    }

    impl FakeState {
        pub(super) fn journal(&self) -> Vec<String> {
            self.journal.lock().expect("journal lock").clone()
        }

        fn record(&self, entry: String) {
            self.journal.lock().expect("journal lock").push(entry);
        }
    }

    struct FakeMigrationPort {
        state: Arc<FakeState>,
    }

    impl MigrationPort for FakeMigrationPort {
        fn migrate<'a>(
            &'a self,
            _config: &'a Config,
            _paths: &'a RuntimePaths,
        ) -> PortFuture<'a> {
            self.state.record("migrate".into());
            let migrate_gate = self
                .state
                .migrate_gate
                .lock()
                .expect("migrate gate lock")
                .clone();
            let migrate_panics = *self
                .state
                .migrate_panics
                .lock()
                .expect("migrate panic lock");
            let state_ = self.state.clone();
            Box::pin(async move {
                state_.migrate_started.notify_one();
                if let Some(gate) = migrate_gate {
                    gate.wait().await;
                }
                if migrate_panics {
                    panic!("migration failed");
                }
            })
        }
    }

    struct FakeProcessPort {
        state: Arc<FakeState>,
    }

    impl ProcessPort for FakeProcessPort {
        fn spawn(&self, spec: &SpawnSpec) -> anyhow::Result<u32> {
            self.state.record("spawn".into());
            self.state.spawn_started.notify_one();
            self.state
                .specs
                .lock()
                .expect("specs lock")
                .push(CapturedSpawn {
                    program: spec.program.clone(),
                    envs: spec.envs.clone(),
                    cwd: spec.cwd.clone(),
                    stream_logs: spec.stream_logs,
                });
            let spawn_gate = self
                .state
                .spawn_gate
                .lock()
                .expect("spawn gate lock")
                .clone();
            if let Some(gate) = spawn_gate {
                gate.wait();
            }
            self.state
                .spawn_results
                .lock()
                .expect("spawn results lock")
                .pop_front()
                .unwrap_or(Ok(4242))
        }

        fn kill_children(&self) {
            self.state.record("kill_children".into());
            if let Some(path) = self
                .state
                .config_file_to_observe
                .lock()
                .expect("observe lock")
                .clone()
            {
                *self
                    .state
                    .config_during_kill_children
                    .lock()
                    .expect("witness lock") = Some(std::fs::read_to_string(&path).ok());
            }
        }

        fn kill_pid(&self, pid: u32) -> PortFuture<'_> {
            self.state.record(format!("kill_pid:{pid}"));
            Box::pin(async {})
        }

        fn wait_pid_exit(&self, pid: u32) -> PortFuture<'_> {
            self.state.record(format!("wait_pid_exit:{pid}"));
            if let Some(path) = self
                .state
                .pid_file_to_observe
                .lock()
                .expect("observe lock")
                .clone()
            {
                *self
                    .state
                    .pid_existed_during_wait
                    .lock()
                    .expect("observed lock") = Some(path.exists());
            }
            let wait_gate = self.state.wait_gate.lock().expect("wait gate lock").clone();
            Box::pin(async move {
                if let Some(gate) = wait_gate {
                    gate.wait().await;
                }
            })
        }
    }

    struct FakePingPort {
        state: Arc<FakeState>,
        answer: bool,
    }

    impl PingPort for FakePingPort {
        fn ping<'a>(
            &'a self,
            url: &'a Url,
            timeout_millis: u64,
            _user_agent: &'a str,
        ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            self.state.record(format!("ping:{url}:{timeout_millis}"));
            let answer = self.answer;
            Box::pin(async move { answer })
        }
    }

    pub(super) struct Harness {
        pub(super) state: Arc<FakeState>,
        data_dir: PathBuf,
        pub(super) pid_file: PathBuf,
        working_dir: PathBuf,
        memos_bin: PathBuf,
    }

    pub(super) fn harness(dir: &TempDir) -> Harness {
        let root = dir.path();
        let data_dir = root.join("memospot-data");
        let working_dir = root.join("working");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        std::fs::create_dir_all(working_dir.join("dist")).expect("working dir");
        let memos_bin = root.join("memos-bin");
        std::fs::write(&memos_bin, b"fake").expect("binary stub");
        Harness {
            state: Arc::default(),
            pid_file: data_dir.join("memos.pid"),
            data_dir,
            working_dir,
            memos_bin,
        }
    }

    /// Wait for the next migration attempt to start. Bounded so a missing
    /// attempt fails the test instead of hanging it.
    async fn wait_for_migration_start(harness_: &Harness) {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            harness_.state.migrate_started.notified(),
        )
        .await
        .expect("migration should start within the timeout");
    }

    /// Wait for the next spawn attempt to start. Bounded so a missing
    /// attempt fails the test instead of hanging it.
    async fn wait_for_spawn_start(harness_: &Harness) {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            harness_.state.spawn_started.notified(),
        )
        .await
        .expect("spawn should start within the timeout");
    }

    /// Poll `future` exactly once and return that poll's result.
    async fn poll_once<F: Future>(mut future: Pin<&mut F>) -> std::task::Poll<F::Output> {
        std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx))).await
    }

    pub(super) fn managed_target() -> ServerTarget {
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        }
    }

    pub(super) fn runtime_for(
        dir: &TempDir,
        harness_: &Harness,
        target: ServerTarget,
        memos: Memos,
    ) -> RuntimeContext {
        let root = dir.path();
        RuntimeContext {
            paths: RuntimePaths {
                memos_bin: harness_.memos_bin.clone(),
                memos_data: root.join("memos-data"),
                memospot_data: harness_.data_dir.clone(),
                memos_db_file: root.join("memos.db"),
                memospot_bin: PathBuf::new(),
                memospot_config_file: root.join("memospot.yaml"),
                memospot_cwd: root.join("cwd"),
            },
            active_server: ActiveServer {
                target,
                user_agent: "test".into(),
            },
            memos,
        }
    }

    fn unbound(harness_: &Harness, ping_answer: bool) -> ManagedMemosServer {
        ManagedMemosServer::with_ports(
            harness_.data_dir.clone(),
            Arc::new(FakeMigrationPort {
                state: harness_.state.clone(),
            }),
            Arc::new(FakeProcessPort {
                state: harness_.state.clone(),
            }),
            Arc::new(FakePingPort {
                state: harness_.state.clone(),
                answer: ping_answer,
            }),
        )
    }

    pub(super) fn bound(
        dir: &TempDir,
        harness_: &Harness,
        target: ServerTarget,
        memos: Memos,
        ping_answer: bool,
    ) -> BoundManagedMemosServer {
        ManagedMemosServer::with_ports(
            harness_.data_dir.clone(),
            Arc::new(FakeMigrationPort {
                state: harness_.state.clone(),
            }),
            Arc::new(FakeProcessPort {
                state: harness_.state.clone(),
            }),
            Arc::new(FakePingPort {
                state: harness_.state.clone(),
                answer: ping_answer,
            }),
        )
        .bind(runtime_for(dir, harness_, target, memos))
    }

    fn previous_memos() -> Memos {
        Memos {
            port: Some(5230),
            ..Memos::default()
        }
    }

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
}

mod exit_cleanup_tests {
    use super::managed_server_tests::{bound, harness, managed_target, runtime_for};
    use crate::runtime_config::{AppState, ConfigStore, PasteImageState};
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
}
