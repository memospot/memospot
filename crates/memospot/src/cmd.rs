//! This module contains the Tauri command handlers for the JS API.
//!
//! Command handlers and state management must be registered
//! in `tauri::Builder`, at `lib.rs`.
//!
//! The TypeScript/JavaScript API is defined in `src-ui/src/lib/tauri.ts`.

#[cfg(test)]
mod tests;

use crate::remote::{RemoteUrlResult, ServerTarget, parse_remote_url};
use crate::runtime_config::{AppState, ConfigUpdateResult, ServerSpawnFailure};
use crate::window::Window;
use crate::{i18n, memos_api, menu};
use config::Config;
use i18n_embed::LanguageLoader;
use json_patch::Patch;
use log::{debug, error, warn};
use tauri::{AppHandle, Runtime, State, Webview, command};

fn apply_locale<R: Runtime>(app: &AppHandle<R>, state: &AppState) {
    let current_locale = state
        .config
        .snapshot()
        .current
        .memospot
        .window
        .locale
        .clone()
        .unwrap_or_default();
    debug!("current locale set to {current_locale}");

    if current_locale.is_empty() || current_locale == "system" {
        i18n::localize();
    } else {
        i18n::reload(current_locale.as_str());
    }

    // Menu construction panics on macOS when executed off the main thread
    // (muda requires `MainThreadMarker`). The mock runtime runs
    // `run_on_main_thread` inline on the calling test thread, so a locale
    // test would crash there. A menu refresh must never interrupt the locale
    // update, so contain a construction panic and keep it a logged error
    // like any other rebuild failure.
    let build = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| menu::build(app)));
    match build {
        Ok(Ok(menu_bar)) => {
            if let Err(error) = app.set_menu(menu_bar) {
                error!("failed to update menu locale: {error}");
            } else if let Some(version) = state.server_status.version() {
                menu::update_memos_version_entry(app, &version);
            }
        }
        Ok(Err(error)) => error!("failed to rebuild menu after locale change: {error}"),
        Err(_) => error!("failed to rebuild menu after locale change: menu panicked"),
    }
}

#[command]
pub async fn get_server_state(state: State<'_, AppState>) -> Result<ServerTarget, String> {
    Ok(state.runtime_snapshot().active_server.target)
}

#[command]
pub async fn get_spawn_failure(
    state: State<'_, AppState>,
) -> Result<Option<ServerSpawnFailure>, String> {
    Ok(state.server_status.spawn_failure())
}

#[command]
pub async fn get_theme(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let config = state.config.snapshot();
    Ok(config
        .current
        .memospot
        .window
        .theme
        .clone()
        .filter(|s| !s.is_empty()))
}

#[command]
pub async fn get_reduce_animation_status(state: State<'_, AppState>) -> Result<bool, String> {
    let config = state.config.snapshot();
    Ok(config
        .current
        .memospot
        .window
        .reduce_animation
        .unwrap_or_default())
}

#[command]
pub async fn get_locale_preference(state: State<'_, AppState>) -> Result<String, String> {
    let config = state.config.snapshot();
    Ok(config
        .current
        .memospot
        .window
        .locale
        .clone()
        .unwrap_or_default())
}

#[command]
pub async fn get_effective_locale() -> Result<String, String> {
    Ok(i18n::LOCALE_LOADER.current_language().to_string())
}

/// Set the application locale.
///
/// The preference is persisted through the managed configuration store and,
/// only after a successful synchronized update, applied live by reloading the
/// localization and rebuilding the menu.
#[command]
pub async fn set_locale<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    new: String,
) -> Result<ConfigUpdateResult, String> {
    debug!("setting locale to {new}");

    let update = state
        .config
        .update_and_persist(|config| {
            config.memospot.window.locale = Some(new.clone());
        })
        .await
        .map_err(|e| e.to_string())?;

    if update.locale_changed {
        apply_locale(&app, &state);
    }

    Ok(update.result)
}

/// Normalize a remote URL through the backend-owned rules.
///
/// Pure derivation with no I/O: the result is the normalized URL for a valid
/// value (empty selects the managed server) or the stable rejection kind.
#[command]
pub async fn normalize_remote_url(raw_url: String) -> Result<RemoteUrlResult, String> {
    Ok(crate::remote::normalize_remote_url(&raw_url))
}

#[command]
pub async fn ping_memos(
    state: State<'_, AppState>,
    memos_url: &str,
    timeout_millis: u64,
) -> Result<bool, String> {
    let url = parse_remote_url(memos_url).map_err(|error| error.kind.as_code().to_string())?;
    let user_agent = state.runtime_snapshot().active_server.user_agent;
    Ok(memos_api::ping_api(&url, timeout_millis, &user_agent).await)
}

#[command]
pub async fn get_env(name: &str) -> Result<String, String> {
    if !name.starts_with("MEMOSPOT_") {
        return Err(String::from(
            "access denied: only MEMOSPOT_ prefixed environment variables can be accessed",
        ));
    }
    Ok(std::env::var(name).unwrap_or_default())
}

/// Get the current app config.
#[command]
pub async fn get_config(state: State<'_, AppState>) -> Result<Config, String> {
    let config = state.config.snapshot();
    Ok((*config.current).clone())
}

/// Get the default app config.
#[command]
pub async fn get_default_config() -> Result<Config, String> {
    Ok(Config::default())
}

/// Apply a configuration patch.
///
/// Only the settings window may call this command; any other caller is rejected
/// with an error before the patch is interpreted as a configuration change. The
/// patch is validated and persisted through the managed configuration store.
/// Invalid patches and persistence failures are returned as errors.
#[command]
pub async fn set_config<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    patch: serde_json::Value,
) -> Result<ConfigUpdateResult, String> {
    let caller = webview.label();
    if caller != Window::Settings.as_str() {
        warn!("rejected configuration update from window `{caller}`");
        return Err(
            "configuration updates are only accepted from the settings window".to_string(),
        );
    }

    let patch_paths: Vec<&str> = patch
        .as_array()
        .map(|operations| {
            operations
                .iter()
                .filter_map(|operation| operation.get("path").and_then(|path| path.as_str()))
                .collect()
        })
        .unwrap_or_default();
    debug!("applying configuration patch paths: {patch_paths:?}");

    let deserialized_patch: Patch = match serde_json::from_value(patch) {
        Ok(p) => p,
        Err(e) => {
            error!("failed to deserialize configuration patch: {e}");
            return Err(format!("failed to deserialize configuration patch: {e}"));
        }
    };

    if deserialized_patch.is_empty() {
        error!("received empty configuration patch. No changes applied.");
        return Err("received empty configuration patch. No changes applied.".to_string());
    }

    let update = state
        .config
        .apply_patch_and_persist(&deserialized_patch)
        .await
        .map_err(|e| e.to_string())?;
    debug!(
        "configuration updated. Restart required: {}",
        update.result.restart_required
    );

    if update.locale_changed {
        apply_locale(&app, &state);
    }

    Ok(update.result)
}

/// Restart the managed Memos server onto the current configuration.
///
/// Only the settings window may call this command, like the
/// configuration update it applies. The shared restart operation
/// reports its outcome in the result instead of failing the
/// invocation: validation failures leave the old server running,
/// post-stop failures roll back to it, and critical failures leave
/// the bound snapshot for a manual retry.
#[command]
pub async fn restart_memos_server<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<crate::server_restart::RestartMemosServerResult, String> {
    let caller = webview.label();
    if caller != Window::Settings.as_str() {
        warn!("rejected Memos server restart from window `{caller}`");
        return Err(
            "Memos server restart is only accepted from the settings window".to_string(),
        );
    }
    Ok(crate::server_restart::restart_managed_server(&app, &state).await)
}

/// Check if a path exists.
///
/// Tauri [implements](https://v2.tauri.app/plugin/file-system/#exists)
/// something similar, but it's walled by the permission system.
#[command]
pub async fn path_exists(path: String) -> Result<bool, String> {
    Ok(std::path::Path::new(&path).exists())
}

#[command]
pub fn zoom_in<R: Runtime>(app: AppHandle<R>) {
    crate::event::zoom_by(&app, crate::event::ZOOM_STEP);
}

#[command]
pub fn zoom_out<R: Runtime>(app: AppHandle<R>) {
    crate::event::zoom_by(&app, -crate::event::ZOOM_STEP);
}

#[command]
pub fn reset_zoom<R: Runtime>(app: AppHandle<R>) {
    crate::event::reset_zoom(&app);
}

#[command]
pub fn toggle_menu_bar<R: Runtime>(app: AppHandle<R>) {
    crate::event::toggle_menu_bar(&app);
}

#[command]
pub fn open_settings<R: Runtime>(app: AppHandle<R>) {
    crate::window::open_settings_window(app);
}

/// Restart the application in place.
#[command]
pub fn restart_app<R: Runtime>(app: AppHandle<R>) {
    app.request_restart();
}
