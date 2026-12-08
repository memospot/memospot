//! Tauri event handler.
use std::str::FromStr;

use crate::cmd;
use crate::memos_process;
use crate::menu;
use crate::menu::MainMenu;
use crate::runtime_config::AppState;
use crate::updater;
use crate::window::Window;
use crate::window_ext::WebviewWindowExt;
use anyhow::{Error, Result, bail};
use dialog::error_dialog;
use log::info;
use log::{debug, error, warn};
#[cfg(not(debug_assertions))]
use tauri::Url;
use tauri::WebviewWindow;
use tauri::WindowEvent;
use tauri::{AppHandle, Manager, RunEvent, Runtime, async_runtime};
use tauri_plugin_opener::OpenerExt;

pub(crate) const ZOOM_STEP: f64 = 0.1;
const ZOOM_MIN: f64 = 0.2;
const ZOOM_MAX: f64 = 5.0;
pub(crate) const SHORTCUT_EVENT: &str = "memospot-shortcut";

/// Release-notes URL for a Memospot version.
///
/// Stable versions link to their tag. Prereleases (including nightlies like
/// `1.0.6-nightly.20261203.42`) publish no tag, and the stripped base is the
/// next unreleased patch, so they link to the releases page instead of a 404.
pub(crate) fn memospot_release_notes_url(version: &semver::Version) -> String {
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
/// Pure policy shared by every zoom path; the [`f64`] level needs no
/// packing now that it lives in managed state instead of an atomic.
/// Rounded to hundredths so stepped levels stay exact, as when the level
/// was packed as `factor * 100` in the old atomic.
pub(crate) fn stepped_zoom(current: f64, delta: f64) -> f64 {
    ((current + delta).clamp(ZOOM_MIN, ZOOM_MAX) * 100.0).round() / 100.0
}

/// Apply a zoom level to all open webview windows and remember it.
fn apply_zoom_level<R: Runtime>(app: &AppHandle<R>, zoom: f64) {
    *app.state::<AppState>()
        .zoom_level
        .write()
        .expect("zoom lock poisoned") = zoom;
    for (_, window) in app.webview_windows() {
        window.set_zoom(zoom).ok();
    }
}

/// Step the remembered zoom level by `delta` and apply it to all windows.
pub(crate) fn zoom_by<R: Runtime>(app: &AppHandle<R>, delta: f64) {
    let current = *app
        .state::<AppState>()
        .zoom_level
        .read()
        .expect("zoom lock poisoned");
    apply_zoom_level(app, stepped_zoom(current, delta));
}

/// Reset zoom to 100% on all windows.
pub(crate) fn reset_zoom<R: Runtime>(app: &AppHandle<R>) {
    apply_zoom_level(app, 1.0);
}

pub(crate) fn handle_shortcut_event<R: Runtime>(app: &AppHandle<R>, payload: &str) {
    let Ok(command) = serde_json::from_str::<String>(payload) else {
        error!("invalid shortcut event payload: {payload}");
        return;
    };

    match command.as_str() {
        "open_settings" => cmd::open_settings(app.clone()),
        "reset_zoom" => cmd::reset_zoom(app.clone()),
        "toggle_menu_bar" => cmd::toggle_menu_bar(app.clone()),
        "zoom_in" => cmd::zoom_in(app.clone()),
        "zoom_out" => cmd::zoom_out(app.clone()),
        _ => error!("unrecognized shortcut command: {command}"),
    }
}

/// Handles Tauri events.
pub fn handle_run_events(app: &AppHandle, run_event: RunEvent) {
    match run_event {
        RunEvent::Exit => handle_exit_event(app),
        RunEvent::ExitRequested { .. } => handle_exit_requested_event(app, run_event),
        RunEvent::MenuEvent { .. } => handle_menu_event(app, run_event)
            .unwrap_or_else(|e| error!("failed to handle menu event: {e}")),
        RunEvent::WindowEvent { .. } => handle_window_event(app, run_event),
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
    on_exit_cleanup(app)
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
    let RunEvent::ExitRequested { api, .. } = run_event else {
        return;
    };

    // Keep the event loop running even if all windows are closed to run cleanup code.
    api.prevent_exit();
    debug!("RunEvent::ExitRequested triggered");
    on_exit_cleanup(app)
}

fn on_exit_cleanup<R: Runtime>(app: &AppHandle<R>) {
    debug!("running before exit cleanup code…");

    // Debug-only server overrides live in the runtime context, never in the
    // current configuration, so the baseline comparison below needs no
    // restore step.
    let state = app.state::<AppState>();
    let config_store = state.config.clone();
    let window_states = state.window_states.clone();
    let config_file = state.runtime.paths.memospot_config_file.clone();
    async_runtime::block_on(async move {
        // Drain queued window-state updates before persisting, so the
        // shutdown write sees the latest geometry.
        window_states.flush().await;
        if let Err(e) = config_store.finalize_persistence().await {
            error_dialog!(
                "Failed to save config file:\n`{}`\n\n{}",
                config_file.display(),
                e
            );
        }
    });

    let runtime = app.state::<AppState>().runtime.clone();
    async_runtime::block_on(async move {
        memos_process::shutdown(&runtime).await;
    });

    app.get_webview_window(Window::Main.into())
        .map(|w| w.hide().ok());
    debug!("finished pre-exit cleanup");
    app.get_webview_window(Window::Main.into())
        .map(|w| w.close().ok());
    info!("Memospot closed.");

    app.cleanup_before_exit();
    std::process::exit(0);
}

/// Handles main menu events defined in [`menu::build`].
fn handle_menu_event<R: Runtime>(app: &AppHandle<R>, run_event: RunEvent) -> Result<(), Error> {
    let RunEvent::MenuEvent(menu_event, ..) = run_event else {
        bail!("expected MenuEvent");
    };
    let event_id = menu_event.id().0.parse::<usize>()?;
    let Some(action) = MainMenu::from_repr(event_id) else {
        bail!("unrecognized menu action for event id #{event_id}");
    };
    let Some(main_window) = app.get_webview_window(Window::Main.into()) else {
        bail!("main window not found");
    };

    let open_link = |url| {
        app.opener().open_url(url, None::<&str>).ok();
    };

    match action {
        MainMenu::AppSettings => {
            crate::window::open_settings_window(app.clone());
        }
        MainMenu::AppBrowseDataDirectory => {
            let state = app.state::<AppState>();
            app.opener().open_url(
                state
                    .runtime
                    .paths
                    .memospot_data
                    .to_string_lossy()
                    .to_string(),
                None::<&str>,
            )?;
        }
        MainMenu::AppBrowseDownloadsDirectory => {
            match crate::paths::PathResolver::from_env().downloads() {
                Ok(downloads) => {
                    app.opener()
                        .open_path(downloads.to_string_lossy().to_string(), None::<&str>)?;
                }
                Err(error) => warn!("failed to resolve the downloads directory: {error}"),
            }
        }
        MainMenu::AppOpenInBrowser => {
            let state = app.state::<AppState>();
            let url = main_window
                .url()
                .map(|url| url.to_string())
                .ok()
                .or_else(|| state.runtime.active_server.target.url().map(str::to_string));
            let Some(url) = url else {
                error!("no URL available to open in browser");
                return Ok(());
            };
            app.opener().open_url(url, None::<&str>)?;
        }
        MainMenu::AppUpdate => {
            let app_ = app.clone();
            updater::manual_check(app_);
        }
        MainMenu::AppQuit => {
            app.exit(0);
        }

        MainMenu::ViewNewWindow => {
            let main_title = main_window.title().unwrap_or_default();
            crate::window::open_main_clone_window(app.clone(), main_title);
        }

        #[cfg(any(debug_assertions, feature = "devtools"))]
        MainMenu::ViewDevTools => {
            main_window.open_devtools();
        }
        MainMenu::ViewToggleMenuBar => {
            if let Ok(visible) = main_window.is_menu_visible() {
                if visible {
                    let _ = main_window.hide_menu();
                } else {
                    let _ = main_window.show_menu();
                }
            }
        }
        MainMenu::ViewRefresh => {
            main_window
                .url()
                .map(|mut url| {
                    url.set_path("/");
                    main_window.navigate(url)
                })
                .ok();
        }
        MainMenu::ViewReload => {
            let menu = menu::build(app)?;
            app.set_menu(menu)?;

            #[cfg(debug_assertions)]
            let url = app.config().build.dev_url.clone();
            #[cfg(not(debug_assertions))]
            let url = Url::parse("tauri://localhost").ok();

            url.map(|u| main_window.navigate(u).ok());
        }
        MainMenu::ViewZoomIn => {
            zoom_by(app, ZOOM_STEP);
        }
        MainMenu::ViewZoomOut => {
            zoom_by(app, -ZOOM_STEP);
        }
        MainMenu::ViewResetZoom => {
            reset_zoom(app);
        }
        MainMenu::HelpMemospotDocumentation => {
            open_link("https://memospot.github.io/");
        }
        MainMenu::HelpMemospotReleaseNotes => {
            let version = app.package_info().version.clone();
            let url = memospot_release_notes_url(&version);
            open_link(url.as_str());
        }
        MainMenu::HelpMemospotReportIssue => {
            open_link("https://github.com/memospot/memospot/issues/new");
        }
        MainMenu::HelpMemosDocumentation => {
            open_link("https://usememos.com/docs");
        }
        MainMenu::HelpMemosReleaseNotes => {
            let current_version = app
                .state::<AppState>()
                .memos_version
                .read()
                .expect("version lock poisoned")
                .clone()
                .unwrap_or_default();
            let changelog_version = current_version.replace(".", "-");
            let url = format!("https://www.usememos.com/changelog/{changelog_version}",);
            open_link(url.as_str());
        }
        _ => {
            error!("unhandled event: {}", menu_event.id().0)
        }
    }
    Ok(())
}

fn handle_window_event<R: Runtime>(app: &AppHandle<R>, run_event: RunEvent)
where
    WebviewWindow<R>: WebviewWindowExt,
{
    let RunEvent::WindowEvent { label, event, .. } = run_event else {
        return;
    };

    if matches!(event, WindowEvent::Destroyed) {
        app.state::<AppState>().paste.remove(&label);
    }

    #[cfg(target_os = "linux")]
    if let WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) = &event
        && let Some(window) = app.get_webview_window(&label)
    {
        crate::drop_files::forward(window, paths.clone());
    }

    let Ok(window) = Window::from_str(&label) else {
        // Main window duplicates use UUID as label, and
        // they don't need to be handled individually.
        return;
    };

    match window {
        Window::Main => {
            match event {
                WindowEvent::Resized { .. } | WindowEvent::Moved { .. } => {
                    if let Some(w) = app.get_webview_window(Window::Main.into()) {
                        w.persist_window_state(&app.state::<AppState>().window_states);
                    }
                }
                WindowEvent::CloseRequested { .. } => {
                    // Close all windows except `main` itself.
                    app.webview_windows()
                        .into_iter()
                        .skip(1)
                        .for_each(|(_, w)| {
                            w.close().ok();
                        });
                }
                _ => {
                    // Ignore other events.
                }
            }
        }
        _ => {
            // Currently, only `main` window events matter.
        }
    }
}
