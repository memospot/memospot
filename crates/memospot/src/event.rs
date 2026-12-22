//! Tauri event dispatch.
//!
//! Menu, shortcut, and window events are decided here against
//! [`AppState`] and carried out through [`EventEffects`]. The production
//! adapter is [`TauriEventEffects`]; tests substitute a recording
//! adapter at the same seam, so dispatch behaviour stays covered
//! without a real opener, updater, or window manager.

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::str::FromStr;

use crate::menu::MainMenu;
use crate::paths::PathResolver;
use crate::runtime_config::AppState;
use crate::updater;
use crate::window::Window;
use crate::window_ext::WebviewWindowExt;
use anyhow::{Error, Result, bail};
use dialog::error_dialog;
use log::info;
use log::{debug, error, warn};
use tauri::Url;
use tauri::WindowEvent;
use tauri::{AppHandle, Manager, RESTART_EXIT_CODE, RunEvent, Runtime, async_runtime};
use tauri_plugin_opener::OpenerExt;

pub(crate) const ZOOM_STEP: f64 = 0.1;
const ZOOM_MIN: f64 = 0.2;
const ZOOM_MAX: f64 = 5.0;
const ZOOM_RESET: f64 = 1.0;
pub(crate) const SHORTCUT_EVENT: &str = "memospot-shortcut";

/// System effects the event dispatchers need.
///
/// Dispatchers in this module own every decision: which URL to build,
/// when opener failures propagate, how zoom steps and clamps, and how
/// window events route. Implementations only carry those decisions out
/// against real windows and plugins, or record them in tests. The
/// production adapter is [`TauriEventEffects`]; the test adapter lives
/// with the dispatch tests in `event/tests/support.rs`.
pub(crate) trait EventEffects {
    /// Whether a main window exists to act on.
    fn has_main_window(&self) -> bool;
    /// Title of the main window, empty when it has none.
    fn main_window_title(&self) -> String;
    /// Current address of the main window, when it has one.
    fn main_window_url(&self) -> Option<Url>;
    /// Whether the main window menu bar is visible, when it can be told.
    fn main_menu_visible(&self) -> Option<bool>;
    /// The user's downloads directory, resolved through the path seam.
    fn downloads_dir(&self) -> std::result::Result<PathBuf, String>;
    /// Address a reload navigates the main window to, when it has one.
    fn reload_url(&self) -> Option<Url>;

    /// Apply a zoom level to every open webview window.
    fn set_zoom(&self, zoom: f64);
    /// Open the settings window, or focus the existing one.
    fn open_settings(&self);
    /// Open the server-updater window, showing and focusing the
    /// existing one when there is one.
    fn open_server_updater(&self);
    /// Open a fresh clone of the main window with `title`.
    fn open_main_clone(&self, title: String);
    /// Open `url` in the default application.
    fn open_url(&self, url: &str) -> Result<()>;
    /// Open `path` in the default application.
    fn open_path(&self, path: &str) -> Result<()>;
    /// Run a manual update check.
    fn check_for_updates(&self);
    /// Request application exit with `exit_code`.
    fn exit(&self, exit_code: i32);
    /// Open the main window developer tools.
    #[cfg(any(debug_assertions, feature = "devtools"))]
    fn open_devtools(&self);
    /// Show or hide the main window menu bar.
    fn set_main_menu_visible(&self, is_visible: bool);
    /// Navigate the main window to `url`.
    fn navigate_main(&self, url: Url);
    /// Rebuild the application menu and install it.
    fn rebuild_menu(&self) -> Result<()>;
    /// Queue the main window's current geometry for persistence.
    fn persist_main_window_state(&self);
    /// Close every window except the main window.
    fn close_other_windows(&self);
    /// Forward files dropped on the window named `label` to its page.
    #[cfg(target_os = "linux")]
    fn forward_dropped_files(&self, label: &str, paths: Vec<PathBuf>);
}

/// Window-event facts the dispatchers branch on.
///
/// Tauri's own event types cannot be built in tests for every variant
/// (a close request carries a private channel), so the run-event entry
/// point maps them onto this shape first.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WindowEventKind {
    Resized,
    Moved,
    CloseRequested,
    Destroyed,
    #[cfg(target_os = "linux")]
    DragDrop(Vec<PathBuf>),
    Other,
}

fn window_event_kind(event: &WindowEvent) -> WindowEventKind {
    match event {
        WindowEvent::Resized(_) => WindowEventKind::Resized,
        WindowEvent::Moved(_) => WindowEventKind::Moved,
        WindowEvent::CloseRequested { .. } => WindowEventKind::CloseRequested,
        WindowEvent::Destroyed => WindowEventKind::Destroyed,
        #[cfg(target_os = "linux")]
        WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
            WindowEventKind::DragDrop(paths.clone())
        }
        _ => WindowEventKind::Other,
    }
}

/// Release-notes URL for a Memospot version.
///
/// Stable versions link to their tag. Prereleases (including nightlies like
/// `1.0.6-nightly.20261203.42`) publish no tag, and the stripped base is the
/// next unreleased patch, so they link to the releases page instead of a 404.
fn memospot_release_notes_url(version: &semver::Version) -> String {
    if version.pre.is_empty() {
        format!(
            "https://github.com/memospot/memospot/releases/tag/v{}.{}.{}",
            version.major, version.minor, version.patch
        )
    } else {
        "https://github.com/memospot/memospot/releases".to_string()
    }
}

/// Step the zoom level by `delta`, clamped to the allowed range.
///
/// Rounded to hundredths so stepped levels stay exact, as when the level
/// was packed as `factor * 100` in the old atomic.
fn stepped_zoom(current: f64, delta: f64) -> f64 {
    ((current + delta).clamp(ZOOM_MIN, ZOOM_MAX) * 100.0).round() / 100.0
}

/// Remember `zoom` and apply it to all open windows.
fn apply_zoom_level(state: &AppState, effects: &dyn EventEffects, zoom: f64) {
    *state.zoom_level.write().expect("zoom lock poisoned") = zoom;
    effects.set_zoom(zoom);
}

/// Step the remembered zoom level by `delta` and apply it to all windows.
fn step_zoom(state: &AppState, effects: &dyn EventEffects, delta: f64) {
    let current = *state.zoom_level.read().expect("zoom lock poisoned");
    apply_zoom_level(state, effects, stepped_zoom(current, delta));
}

fn toggle_main_menu_bar(effects: &dyn EventEffects) {
    if let Some(is_visible) = effects.main_menu_visible() {
        effects.set_main_menu_visible(!is_visible);
    }
}

/// Step the zoom level on the app reached through `app` by `delta`.
pub(crate) fn zoom_by<R: Runtime>(app: &AppHandle<R>, delta: f64) {
    let effects = TauriEventEffects { app: app.clone() };
    step_zoom(&app.state::<AppState>(), &effects, delta);
}

/// Reset zoom to 100% on the app reached through `app`.
pub(crate) fn reset_zoom<R: Runtime>(app: &AppHandle<R>) {
    let effects = TauriEventEffects { app: app.clone() };
    apply_zoom_level(&app.state::<AppState>(), &effects, ZOOM_RESET);
}

/// Toggle the menu bar on the app reached through `app`.
pub(crate) fn toggle_menu_bar<R: Runtime>(app: &AppHandle<R>) {
    let effects = TauriEventEffects { app: app.clone() };
    toggle_main_menu_bar(&effects);
}

/// Dispatch a shortcut payload arriving on [`SHORTCUT_EVENT`].
pub(crate) fn dispatch_shortcut(state: &AppState, effects: &dyn EventEffects, payload: &str) {
    let Ok(command) = serde_json::from_str::<String>(payload) else {
        error!("invalid shortcut event payload: {payload}");
        return;
    };

    match command.as_str() {
        "open_settings" => effects.open_settings(),
        "reset_zoom" => apply_zoom_level(state, effects, ZOOM_RESET),
        "toggle_menu_bar" => toggle_main_menu_bar(effects),
        "zoom_in" => step_zoom(state, effects, ZOOM_STEP),
        "zoom_out" => step_zoom(state, effects, -ZOOM_STEP),
        _ => error!("unrecognized shortcut command: {command}"),
    }
}

/// Handle a shortcut event on the app reached through `app`.
pub(crate) fn handle_shortcut_event<R: Runtime>(app: &AppHandle<R>, payload: &str) {
    let effects = TauriEventEffects { app: app.clone() };
    dispatch_shortcut(&app.state::<AppState>(), &effects, payload);
}

/// Dispatch a main-menu event by its string id.
///
/// `package_version` supplies the version the release-notes action
/// builds its URL from. Errors from the opener and the menu rebuild
/// propagate to the caller; help-link opener failures are ignored, as
/// before.
pub(crate) fn dispatch_menu_event(
    state: &AppState,
    effects: &dyn EventEffects,
    event_id: &str,
    package_version: &semver::Version,
) -> Result<(), Error> {
    let event_id = event_id.parse::<usize>()?;
    let Some(action) = MainMenu::from_repr(event_id) else {
        bail!("unrecognized menu action for event id #{event_id}");
    };
    // The updater entry also works from non-main windows (the
    // macOS app menu is application-wide): it never needs the
    // main window to exist.
    if matches!(action, MainMenu::AppServerUpdater) {
        effects.open_server_updater();
        return Ok(());
    }
    if !effects.has_main_window() {
        bail!("main window not found");
    }

    let open_link = |url: &str| {
        effects.open_url(url).ok();
    };

    match action {
        MainMenu::AppSettings => {
            effects.open_settings();
        }
        MainMenu::AppBrowseDataDirectory => {
            let data_directory = state
                .runtime_snapshot()
                .paths
                .memospot_data
                .to_string_lossy()
                .into_owned();
            effects.open_url(&data_directory)?;
        }
        MainMenu::AppBrowseDownloadsDirectory => match effects.downloads_dir() {
            Ok(downloads) => {
                effects.open_path(&downloads.to_string_lossy())?;
            }
            Err(error) => warn!("failed to resolve the downloads directory: {error}"),
        },
        MainMenu::AppOpenInBrowser => {
            let url = effects
                .main_window_url()
                .map(|url| url.to_string())
                .or_else(|| {
                    state
                        .runtime_snapshot()
                        .active_server
                        .target
                        .url()
                        .map(str::to_string)
                });
            let Some(url) = url else {
                error!("no URL available to open in browser");
                return Ok(());
            };
            effects.open_url(&url)?;
        }
        MainMenu::AppUpdate => {
            effects.check_for_updates();
        }
        MainMenu::AppQuit => {
            effects.exit(0);
        }

        MainMenu::ViewNewWindow => {
            let main_title = effects.main_window_title();
            effects.open_main_clone(main_title);
        }

        #[cfg(any(debug_assertions, feature = "devtools"))]
        MainMenu::ViewDevTools => {
            effects.open_devtools();
        }
        MainMenu::ViewToggleMenuBar => {
            toggle_main_menu_bar(effects);
        }
        MainMenu::ViewRefresh => {
            if let Some(mut url) = effects.main_window_url() {
                url.set_path("/");
                effects.navigate_main(url);
            }
        }
        MainMenu::ViewReload => {
            effects.rebuild_menu()?;

            if let Some(url) = effects.reload_url() {
                effects.navigate_main(url);
            }
        }
        MainMenu::ViewZoomIn => {
            step_zoom(state, effects, ZOOM_STEP);
        }
        MainMenu::ViewZoomOut => {
            step_zoom(state, effects, -ZOOM_STEP);
        }
        MainMenu::ViewResetZoom => {
            apply_zoom_level(state, effects, ZOOM_RESET);
        }
        MainMenu::HelpMemospotDocumentation => {
            open_link("https://memospot.github.io/");
        }
        MainMenu::HelpMemospotReleaseNotes => {
            let url = memospot_release_notes_url(package_version);
            open_link(&url);
        }
        MainMenu::HelpMemospotReportIssue => {
            open_link("https://github.com/memospot/memospot/issues/new");
        }
        MainMenu::HelpMemosDocumentation => {
            open_link("https://usememos.com/docs");
        }
        MainMenu::HelpMemosReleaseNotes => {
            let current_version = state.server_status.version().unwrap_or_default();
            let changelog_version = current_version.replace(".", "-");
            let url = format!("https://www.usememos.com/changelog/{changelog_version}",);
            open_link(&url);
        }
        _ => {
            error!("unhandled event: {}", event_id)
        }
    }
    Ok(())
}

/// What a close request does to the window named `label`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WindowCloseAction {
    /// Close normally (destroy the window).
    Normal,
    /// Prevent the close and hide instead: the window's
    /// backend operation outlives the window, and reopening
    /// reattaches to its live state.
    Hide,
}

/// Pure close policy: only the server-updater and
/// backup-manager windows hide (their backend operations
/// outlive the window).
pub(crate) fn window_close_action(label: &str) -> WindowCloseAction {
    if label == Window::ServerUpdater.as_str() || label == Window::BackupManager.as_str() {
        WindowCloseAction::Hide
    } else {
        WindowCloseAction::Normal
    }
}

/// Dispatch a window event for the window named `label`.
///
/// Destroyed windows forget their paste-image token and Linux file
/// drops forward to the page before the label is classified, so main
/// clones (UUID labels) get both. Only the main window itself persists
/// geometry and closes the other windows on close request.
pub(crate) fn dispatch_window_event(
    state: &AppState,
    effects: &dyn EventEffects,
    label: &str,
    event: &WindowEventKind,
) {
    if matches!(event, WindowEventKind::Destroyed) {
        state.paste.remove(label);
    }

    #[cfg(target_os = "linux")]
    if let WindowEventKind::DragDrop(paths) = event {
        effects.forward_dropped_files(label, paths.clone());
    }

    let Ok(window) = Window::from_str(label) else {
        // Main window duplicates use UUID as label, and
        // they don't need to be handled individually.
        return;
    };

    if !matches!(window, Window::Main) {
        // Currently, only `main` window events matter.
        return;
    }

    match event {
        WindowEventKind::Resized | WindowEventKind::Moved => {
            effects.persist_main_window_state();
        }
        WindowEventKind::CloseRequested => {
            effects.close_other_windows();
        }
        _ => {
            // Ignore other events.
        }
    }
}

/// Production [`EventEffects`] adapter over a Tauri app handle.
struct TauriEventEffects<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> EventEffects for TauriEventEffects<R> {
    fn has_main_window(&self) -> bool {
        self.app.get_webview_window(Window::Main.into()).is_some()
    }

    fn main_window_title(&self) -> String {
        self.app
            .get_webview_window(Window::Main.into())
            .map(|window| window.title().unwrap_or_default())
            .unwrap_or_default()
    }

    fn main_window_url(&self) -> Option<Url> {
        self.app
            .get_webview_window(Window::Main.into())
            .and_then(|window| window.url().ok())
    }

    fn main_menu_visible(&self) -> Option<bool> {
        self.app
            .get_webview_window(Window::Main.into())
            .and_then(|window| window.is_menu_visible().ok())
    }

    fn downloads_dir(&self) -> std::result::Result<PathBuf, String> {
        PathResolver::from_env()
            .downloads()
            .map_err(|error| error.to_string())
    }

    fn reload_url(&self) -> Option<Url> {
        #[cfg(debug_assertions)]
        {
            self.app.config().build.dev_url.clone()
        }
        #[cfg(not(debug_assertions))]
        {
            Url::parse("tauri://localhost").ok()
        }
    }

    fn set_zoom(&self, zoom: f64) {
        for (_, window) in self.app.webview_windows() {
            window.set_zoom(zoom).ok();
        }
    }

    fn open_settings(&self) {
        crate::window::open_settings_window(self.app.clone());
    }

    fn open_server_updater(&self) {
        crate::window::open_server_updater_window(self.app.clone());
    }

    fn open_main_clone(&self, title: String) {
        crate::window::open_main_clone_window(self.app.clone(), title);
    }

    fn open_url(&self, url: &str) -> Result<()> {
        self.app.opener().open_url(url, None::<&str>)?;
        Ok(())
    }

    fn open_path(&self, path: &str) -> Result<()> {
        self.app.opener().open_path(path, None::<&str>)?;
        Ok(())
    }

    fn check_for_updates(&self) {
        updater::manual_check(self.app.clone());
    }

    fn exit(&self, exit_code: i32) {
        self.app.exit(exit_code);
    }

    #[cfg(any(debug_assertions, feature = "devtools"))]
    fn open_devtools(&self) {
        if let Some(window) = self.app.get_webview_window(Window::Main.into()) {
            window.open_devtools();
        }
    }

    fn set_main_menu_visible(&self, is_visible: bool) {
        if let Some(window) = self.app.get_webview_window(Window::Main.into()) {
            if is_visible {
                window.show_menu().ok();
            } else {
                window.hide_menu().ok();
            };
        }
    }

    fn navigate_main(&self, url: Url) {
        if let Some(window) = self.app.get_webview_window(Window::Main.into()) {
            window.navigate(url).ok();
        }
    }

    fn rebuild_menu(&self) -> Result<()> {
        let menu = crate::menu::build(&self.app)?;
        self.app.set_menu(menu)?;
        Ok(())
    }

    fn persist_main_window_state(&self) {
        if let Some(window) = self.app.get_webview_window(Window::Main.into()) {
            window.persist_window_state(&self.app.state::<AppState>().window_states);
        }
    }

    fn close_other_windows(&self) {
        self.app
            .webview_windows()
            .into_iter()
            .filter(|(label, _)| label != Window::Main.as_str())
            .for_each(|(label, window)| {
                if label == Window::ServerUpdater.as_str()
                    || label == Window::BackupManager.as_str()
                {
                    // Destroy bypasses the hide-on-close intercept:
                    // keeping a hidden updater/backup-manager
                    // window alive here would stop the
                    // last-window-closed exit on Windows/Linux,
                    // stranding a windowless process.
                    window.destroy().ok();
                } else {
                    window.close().ok();
                }
            });
    }

    #[cfg(target_os = "linux")]
    fn forward_dropped_files(&self, label: &str, paths: Vec<PathBuf>) {
        if let Some(window) = self.app.get_webview_window(label) {
            crate::drop_files::forward(window, paths);
        }
    }
}

/// Handles Tauri events.
pub fn handle_run_events<R: Runtime>(app: &AppHandle<R>, run_event: RunEvent) {
    match run_event {
        RunEvent::Exit => handle_exit_event(app),
        RunEvent::ExitRequested { .. } => handle_exit_requested_event(app, run_event),
        RunEvent::MenuEvent(menu_event) => {
            let effects = TauriEventEffects { app: app.clone() };
            let package_version = app.package_info().version.clone();
            dispatch_menu_event(
                &app.state::<AppState>(),
                &effects,
                &menu_event.id().0,
                &package_version,
            )
            .unwrap_or_else(|e| error!("failed to handle menu event: {e}"));
        }
        RunEvent::WindowEvent { label, event, .. } => {
            // Hide-on-close for the updater and backup-manager
            // windows lives here, where the close-request api
            // is still available; the decision itself is the
            // pure window_close_action.
            if let WindowEvent::CloseRequested { api, .. } = &event
                && window_close_action(&label) == WindowCloseAction::Hide
            {
                api.prevent_close();
                if let Some(window) = app.get_webview_window(label.as_str()) {
                    window.hide().ok();
                }
                return;
            }
            let effects = TauriEventEffects { app: app.clone() };
            dispatch_window_event(
                &app.state::<AppState>(),
                &effects,
                &label,
                &window_event_kind(&event),
            );
        }
        _ => {}
    }
}

/// Handles the [`RunEvent::Exit`] event.
///
/// Not the recommended way to run events on exit, but it's the only
/// thing that works when closing the app via the dock on macOS.
///
/// See `handle_exit_requested_event` for details.
fn handle_exit_event<R: Runtime>(app: &AppHandle<R>) {
    debug!("RunEvent::Exit triggered");
    run_shutdown(app, true);
}

/// Handles the `RunEvent::ExitRequested` event.
///
/// On macOS, this only triggers when closing the window with the X button.
///
/// To work around this, the built-in `quit()` menu action was replaced with
/// a custom `CmdOrCtrl+Q` binding that calls `app.exit(0)`, ensuring both
/// the shortcut and menu option trigger this event.
///
/// Closing via the dock still skips this event; in that case, we rely on
/// [`RunEvent::Exit`], which behaves correctly.
fn handle_exit_requested_event<R: Runtime>(app: &AppHandle<R>, run_event: RunEvent) {
    let RunEvent::ExitRequested { code, api, .. } = run_event else {
        return;
    };

    if code == Some(RESTART_EXIT_CODE) {
        debug!("restart requested…");
        run_shutdown(app, false);
        return;
    }

    // Keep the event loop running even if all windows are closed to run cleanup code.
    api.prevent_exit();
    debug!("RunEvent::ExitRequested triggered");
    on_exit_cleanup(app)
}

fn run_shutdown<R: Runtime>(app: &AppHandle<R>, report_error: bool) {
    let state = app.state::<AppState>();
    if let Err(e) = async_runtime::block_on(state.shutdown()) {
        if report_error {
            error_dialog!(
                "Failed to save config file:\n`{}`\n\n{}",
                state
                    .runtime_snapshot()
                    .paths
                    .memospot_config_file
                    .display(),
                e
            );
        } else {
            error!("failed to persist configuration on exit: {e}");
        }
    }
}

fn on_exit_cleanup<R: Runtime>(app: &AppHandle<R>) {
    debug!("running before exit cleanup code…");

    run_shutdown(app, true);

    app.get_webview_window(Window::Main.into())
        .map(|w| w.hide().ok());
    debug!("finished pre-exit cleanup");
    app.get_webview_window(Window::Main.into())
        .map(|w| w.close().ok());
    info!("Memospot closed.");

    app.cleanup_before_exit();
    std::process::exit(0);
}
