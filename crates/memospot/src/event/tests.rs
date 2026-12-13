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
