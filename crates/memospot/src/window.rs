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
use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};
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
        .runtime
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

/// Open a fresh clone of the main window.
///
/// Clones carry UUID labels by design, so every call opens new.
/// Fire-and-forget: build failures are logged at this seam.
pub fn open_main_clone_window<R: Runtime>(app: AppHandle<R>, title: String) {
    let memos_url_ = app
        .state::<AppState>()
        .runtime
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
mod tests {
    use super::{Window, canvas_init_script, main_window_position};
    use tauri_utils::config::WindowConfig;

    fn window_config(label: &str) -> WindowConfig {
        WindowConfig {
            label: label.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn main_window_position_finds_labeled_entry_first() {
        // GIVEN a window list with the main entry first
        let windows = vec![
            window_config(Window::Main.as_str()),
            window_config(Window::Settings.as_str()),
        ];

        // WHEN the main position is resolved THEN it points at the labeled entry
        assert_eq!(main_window_position(&windows), Some(0));
    }

    #[test]
    fn main_window_position_finds_labeled_entry_out_of_order() {
        // GIVEN a window list with the main entry after another entry
        let windows = vec![
            window_config(Window::Settings.as_str()),
            window_config(Window::Main.as_str()),
        ];

        // WHEN the main position is resolved THEN ordering never matters
        assert_eq!(main_window_position(&windows), Some(1));
    }

    #[test]
    fn main_window_position_returns_none_without_main_label() {
        // GIVEN a window list with no main entry
        let windows = vec![window_config(Window::Settings.as_str())];

        // WHEN the main position is resolved THEN it reports the missing entry
        assert_eq!(main_window_position(&windows), None);

        // AND an empty list reports the same missing entry
        assert_eq!(main_window_position(&[]), None);
    }

    #[test]
    fn canvas_init_script_replaces_origin_placeholder_once() {
        // GIVEN a Memos URL
        let script = canvas_init_script(Some("https://memos.example.com/path"));

        // WHEN the script is rendered THEN the placeholder is gone
        assert!(!script.contains("__MEMOSPOT_MEMOS_ORIGIN__"));

        // AND the quoted origin appears exactly once
        assert_eq!(script.matches("\"https://memos.example.com\"").count(), 1);
    }

    #[test]
    fn canvas_init_script_fails_closed_on_invalid_url() {
        // GIVEN an invalid URL
        let script = canvas_init_script(Some("not a url"));

        // WHEN rendered THEN the origin is empty and cannot match a page
        assert!(script.contains("const memosOrigin = \"\";"));
    }
}
