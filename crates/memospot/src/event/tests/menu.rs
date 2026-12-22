use super::support::*;
use crate::event::{dispatch_menu_event, dispatch_shortcut};
use crate::menu::MainMenu;
use crate::remote::{RemoteUrlErrorKind, ServerTarget};
use crate::runtime_config::AppState;
use std::path::PathBuf;
use tempfile::TempDir;

fn dispatch_menu(
    state: &AppState,
    effects: &RecordingEffects,
    action: MainMenu,
    package_version: &str,
) -> anyhow::Result<()> {
    let version: semver::Version = package_version.parse().expect("test version should parse");
    dispatch_menu_event(state, effects, &action.id().0, &version)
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

        dispatch_menu(&state, &effects, action, "1.0.5").expect("zoom action should succeed");

        assert_eq!(
            effects.journal(),
            vec![format!("set_zoom:{expected_level}")]
        );
        assert_eq!(zoom_level(&state), expected_level);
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
        (MainMenu::AppServerUpdater, "open_server_updater"),
        (MainMenu::AppQuit, "exit:0"),
        (MainMenu::AppUpdate, "check_updates"),
        (MainMenu::ViewNewWindow, "open_clone:Memospot"),
    ];
    for (action, expected) in cases {
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();

        dispatch_menu(&state, &effects, action, "1.0.5").expect("menu action should succeed");

        assert_eq!(effects.journal(), vec![expected.to_string()]);
    }
}

#[test]
fn updater_menu_action_opens_without_a_main_window() {
    // GIVEN no main window (e.g. only the settings window is
    // focused under the macOS app menu)
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let effects = RecordingEffects {
        has_main_window: false,
        ..Default::default()
    };

    // WHEN the updater entry is chosen THEN it opens anyway,
    // unlike actions that bail without a main window
    dispatch_menu(&state, &effects, MainMenu::AppServerUpdater, "1.0.5")
        .expect("updater action should succeed without a main window");
    assert_eq!(effects.journal(), vec!["open_server_updater".to_string()]);
    assert!(dispatch_menu(&state, &effects, MainMenu::AppSettings, "1.0.5").is_err());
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
        state.server_status.record_version("0.24.1".to_string());
        let effects = RecordingEffects::default();

        dispatch_menu(&state, &effects, action, "1.0.5").expect("help action should succeed");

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

    let state = event_state(&dir);
    state
        .runtime
        .write()
        .expect("runtime lock poisoned")
        .active_server
        .target = ServerTarget::Invalid {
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
