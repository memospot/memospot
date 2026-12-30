//! Webview windows.
//!
//! Single home for "how a window is built": the [`Window`] label enum plus
//! the builders that create main, settings, and main-clone windows. Menu,
//! command, and shortcut dispatch all call in here instead of carrying their
//! own builder copies.

use std::convert::AsRef;
use std::fmt;
use strum::{AsRefStr, EnumString, IntoStaticStr};

const CANVAS_INIT_SCRIPT: &str = include_str!("polyfills/canvas_theme.js");

/// Build the document-start script that applies the saved Memos theme before
/// its app stylesheet and scripts run.
///
/// The script is limited to the configured Memos origin and the top frame. Its
/// injected style is removed once the page finishes loading, after which Memos
/// keeps ownership of later theme changes.
pub fn canvas_init_script(memos_url: Option<&str>) -> String {
    let origin = memos_url
        .and_then(|url| url::Url::parse(url).ok())
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    let origin = serde_json::to_string(&origin).unwrap_or_else(|_| "\"\"".to_string());
    CANVAS_INIT_SCRIPT.replacen("\"__MEMOSPOT_MEMOS_ORIGIN__\"", &origin, 1)
}

#[derive(AsRefStr, EnumString, IntoStaticStr)]
pub enum Window {
    #[strum(serialize = "main")]
    Main,
    #[strum(serialize = "settings")]
    Settings,
    #[strum(serialize = "server-updater")]
    ServerUpdater,
    #[strum(serialize = "backup-manager")]
    BackupManager,
}

impl Window {
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }
}

impl fmt::Display for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

use crate::menu::MainMenu;
use crate::route::Route;
use crate::runtime_config::AppState;
use log::{debug, error};
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};
use tauri_utils::config::WindowConfig;
use uuid::Uuid;

/// Position of the main window in a Tauri window-config list.
///
/// Looked up by [`Window::Main`] label so config ordering never matters.
pub(crate) fn main_window_position(windows: &[WindowConfig]) -> Option<usize> {
    windows
        .iter()
        .position(|config| config.label == Window::Main.as_str())
}

/// Build the configured main window with the canvas initialization script.
///
/// Resolves the main window by [`Window::Main`] label instead of assuming it
/// is the first entry. The main window config uses `create = false`, so this
/// is the single place that constructs it. Returns a descriptive error when
/// no `main` entry exists instead of running windowless; the missing entry is
/// a packaging error.
pub fn build_main_window<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let Some(position) = main_window_position(&app.config().app.windows) else {
        return Err(anyhow::anyhow!("main window config with label `main` not found").into());
    };
    let config = &app.config().app.windows[position];
    let memos_url_ = app
        .state::<AppState>()
        .runtime_snapshot()
        .active_server
        .target
        .url()
        .map(str::to_string);
    WebviewWindowBuilder::from_config(app, config)?
        .initialization_script(canvas_init_script(memos_url_.as_deref()))
        .build()?;
    Ok(())
}

/// Open the settings window, focusing it if already open.
///
/// Fire-and-forget: build failures are logged at this seam. If focusing an
/// existing window fails, falls back to opening fresh so the action always
/// yields a visible settings window.
pub fn open_settings_window<R: Runtime>(app: AppHandle<R>) {
    if let Some(existing) = app.get_webview_window(Window::Settings.into()) {
        if existing.set_focus().is_ok() {
            return;
        }
        debug!("failed to focus existing settings window; opening fresh");
    }
    tauri::async_runtime::spawn(async move {
        let empty_menu = match crate::menu::build_empty(&app) {
            Ok(menu) => menu,
            Err(e) => {
                error!("failed to build empty menu for settings window: {e}");
                match tauri::menu::Menu::with_items(&app, &[]) {
                    Ok(menu) => menu,
                    Err(e) => {
                        error!("failed to build fallback empty menu: {e}");
                        return;
                    }
                }
            }
        };
        let new_window = WebviewWindowBuilder::new(
            &app,
            Window::Settings.to_string(),
            WebviewUrl::App(Route::Settings.into()),
        )
        .title(MainMenu::AppSettings.text().replace("&", ""))
        .center()
        .min_inner_size(800.0, 600.0)
        .inner_size(1160.0, 720.0)
        .auto_resize()
        .disable_drag_drop_handler()
        .zoom_hotkeys_enabled(true)
        .visible(cfg!(debug_assertions))
        .focused(true)
        .menu(empty_menu);

        build_window(new_window, "settings");
    });
}

/// Open the server-updater window, showing and focusing it if
/// it already exists (close hides it instead of destroying it,
/// so the backend operation keeps running while hidden).
///
/// Fire-and-forget like [`open_settings_window`]: build failures
/// are logged at this seam.
pub fn open_server_updater_window<R: Runtime>(app: AppHandle<R>) {
    if let Some(existing) = app.get_webview_window(Window::ServerUpdater.into()) {
        // The window only ever hides (never destroys) on close,
        // so an existing window whose show/focus fails cannot be
        // replaced by a fresh build under the same label.
        let was_hidden = !existing.is_visible().unwrap_or(true);
        if existing.show().is_ok() && existing.set_focus().is_ok() {
            if was_hidden {
                // The webview persists across hide/show, so per-open page
                // state must be re-derived by the page on each reopen.
                let _ = app.emit_to(Window::ServerUpdater.as_str(), "server-updater-shown", ());
            }
            return;
        }
        error!("failed to show existing server-updater window");
        return;
    }
    tauri::async_runtime::spawn(async move {
        let empty_menu = match crate::menu::build_empty(&app) {
            Ok(menu) => menu,
            Err(e) => {
                error!("failed to build empty menu for server-updater window: {e}");
                match tauri::menu::Menu::with_items(&app, &[]) {
                    Ok(menu) => menu,
                    Err(e) => {
                        error!("failed to build fallback empty menu: {e}");
                        return;
                    }
                }
            }
        };
        let new_window = WebviewWindowBuilder::new(
            &app,
            Window::ServerUpdater.to_string(),
            WebviewUrl::App(Route::ServerUpdater.into()),
        )
        .title(MainMenu::AppServerUpdater.text().replace("&", ""))
        .center()
        .min_inner_size(720.0, 520.0)
        .inner_size(900.0, 640.0)
        .auto_resize()
        .disable_drag_drop_handler()
        .zoom_hotkeys_enabled(true)
        .visible(cfg!(debug_assertions))
        .focused(true)
        .menu(empty_menu);

        build_window(new_window, "server-updater");
    });
}

/// Open the backup-manager window, showing and focusing it if
/// it already exists (close hides it instead of destroying it,
/// so the backend operation keeps running while hidden).
///
/// Fire-and-forget like [`open_server_updater_window`]: build
/// failures are logged at this seam.
pub fn open_backup_manager_window<R: Runtime>(app: AppHandle<R>) {
    if let Some(existing) = app.get_webview_window(Window::BackupManager.into()) {
        // The window only ever hides (never destroys) on close,
        // so an existing window whose show/focus fails cannot be
        // replaced by a fresh build under the same label.
        if existing.show().is_ok() && existing.set_focus().is_ok() {
            return;
        }
        error!("failed to show existing backup-manager window");
        return;
    }
    tauri::async_runtime::spawn(async move {
        let empty_menu = match crate::menu::build_empty(&app) {
            Ok(menu) => menu,
            Err(e) => {
                error!("failed to build empty menu for backup-manager window: {e}");
                match tauri::menu::Menu::with_items(&app, &[]) {
                    Ok(menu) => menu,
                    Err(e) => {
                        error!("failed to build fallback empty menu: {e}");
                        return;
                    }
                }
            }
        };
        let new_window = WebviewWindowBuilder::new(
            &app,
            Window::BackupManager.to_string(),
            WebviewUrl::App(Route::BackupManager.into()),
        )
        .title(crate::fl!("window-backup-manager"))
        .center()
        .min_inner_size(720.0, 520.0)
        .inner_size(900.0, 640.0)
        .auto_resize()
        .disable_drag_drop_handler()
        .zoom_hotkeys_enabled(true)
        .visible(cfg!(debug_assertions))
        .focused(true)
        .menu(empty_menu);

        build_window(new_window, "backup-manager");
    });
}

/// Open a fresh clone of the main window.
///
/// Clones carry UUID labels by design, so every call opens new.
/// Fire-and-forget: build failures are logged at this seam.
pub fn open_main_clone_window<R: Runtime>(app: AppHandle<R>, title: String) {
    let memos_url_ = app
        .state::<AppState>()
        .runtime_snapshot()
        .active_server
        .target
        .url()
        .map(str::to_string);
    tauri::async_runtime::spawn(async move {
        let empty_menu = match crate::menu::build_empty(&app) {
            Ok(menu) => menu,
            Err(e) => {
                error!("failed to build empty menu for new window: {e}");
                match tauri::menu::Menu::with_items(&app, &[]) {
                    Ok(menu) => menu,
                    Err(e) => {
                        error!("failed to build fallback empty menu: {e}");
                        return;
                    }
                }
            }
        };
        let builder = WebviewWindowBuilder::new(
            &app,
            Uuid::new_v4(),
            WebviewUrl::App(Route::Loader.into()),
        )
        .title(title)
        .auto_resize()
        .initialization_script(canvas_init_script(memos_url_.as_deref()))
        .visible(cfg!(debug_assertions))
        .focused(true)
        .menu(empty_menu);
        // Linux keeps the native handler; see `drop_files`.
        #[cfg(not(target_os = "linux"))]
        let builder = builder.disable_drag_drop_handler();

        build_window(builder, "main clone");
    });
}

/// Shared spawn tail: build with the macOS title-bar treatment, logging failures.
fn build_window<R: Runtime>(builder: WebviewWindowBuilder<R, AppHandle<R>>, what: &str) {
    #[cfg(not(target_os = "macos"))]
    if let Err(e) = builder.build() {
        error!("failed to open {what} window: {e}");
    }
    #[cfg(target_os = "macos")]
    if let Err(e) = builder
        .title_bar_style(tauri::TitleBarStyle::Visible)
        .build()
    {
        error!("failed to open {what} window: {e}");
    }
}

#[cfg(test)]
mod tests;
