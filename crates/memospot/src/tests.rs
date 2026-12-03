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
        AppState {
            runtime: runtime_context(),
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

mod zoom_tests {
    use crate::event::{ZOOM_STEP, stepped_zoom};

    #[test]
    fn stepped_zoom_steps_from_current_level() {
        // GIVEN the default level THEN one step lands exactly on 1.1 / 0.9.
        assert_eq!(stepped_zoom(1.0, ZOOM_STEP), 1.1);
        assert_eq!(stepped_zoom(1.0, -ZOOM_STEP), 0.9);
    }

    #[test]
    fn stepped_zoom_clamps_at_bounds() {
        // GIVEN a level at the ceiling THEN stepping up stays clamped.
        assert_eq!(stepped_zoom(5.0, ZOOM_STEP), 5.0);
        // AND a level at the floor THEN stepping down stays clamped.
        assert_eq!(stepped_zoom(0.2, -ZOOM_STEP), 0.2);
        // AND overshoots clamp rather than wrap or exceed.
        assert_eq!(stepped_zoom(4.95, ZOOM_STEP), 5.0);
        assert_eq!(stepped_zoom(0.25, -ZOOM_STEP), 0.2);
    }
}

mod release_notes_tests {
    use crate::event::memospot_release_notes_url;

    fn version(value: &str) -> semver::Version {
        value.parse().expect("test version should parse")
    }

    #[test]
    fn stable_version_links_to_its_tag() {
        // GIVEN a stable version WHEN the release-notes URL is built
        // THEN it points at that version tag.
        assert_eq!(
            memospot_release_notes_url(&version("1.0.5")),
            "https://github.com/memospot/memospot/releases/tag/v1.0.5"
        );
    }

    #[test]
    fn prerelease_version_links_to_releases_page() {
        // GIVEN a nightly version with no published tag
        // WHEN the release-notes URL is built
        // THEN it points at the releases page instead of a 404 tag URL.
        assert_eq!(
            memospot_release_notes_url(&version("1.0.6-nightly.20261203.42")),
            "https://github.com/memospot/memospot/releases"
        );
        // AND other prereleases behave the same.
        assert_eq!(
            memospot_release_notes_url(&version("1.0.6-beta.1")),
            "https://github.com/memospot/memospot/releases"
        );
    }
}
