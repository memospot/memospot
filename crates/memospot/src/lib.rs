mod cmd;
#[cfg(target_os = "linux")]
mod drop_files;
mod event;
mod i18n;
mod init;
#[cfg(test)]
mod installer_invariants;
mod managed_server;
mod memos_api;
mod memos_log;
mod menu;
#[cfg(target_os = "linux")]
mod paste_image;
#[cfg(target_os = "linux")]
mod paste_image_gtk;
mod paths;
mod remote;
mod route;
mod runtime_config;
mod sqlite;
#[cfg(test)]
mod tests;
mod updater;
mod webview;
mod window;
mod window_ext;
mod window_state;
mod zip;

use crate::event::handle_run_events;
use crate::remote::ServerTarget;
use crate::route::Route;
#[cfg(debug_assertions)]
use crate::runtime_config::apply_debug_overrides;
use crate::runtime_config::{
    ActiveServer, AppState, ConfigStore, RuntimeContext, RuntimePaths,
};
use crate::window::{Window, build_main_window, main_window_position};
use dialog::*;
use i18n::*;
use log::{debug, info, warn};
use std::env;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::webview::PageLoadEvent;
use tauri::{Listener, Manager, async_runtime};
use tauri_utils::config::WindowConfig;
use window_ext::WindowConfigExt;

/// Directory name for the Memospot data directory.
///
/// Notes live here. The Windows uninstaller can recursively delete paths
/// derived from the bundle identifier, so this name must never equal the
/// identifier.
pub const APP_DATA_DIR_NAME: &str = "memospot";

#[warn(unused_extern_crates)]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    localize();

    init::ensure_webview();

    let memospot_data = init::data_path(APP_DATA_DIR_NAME);
    let config_path = memospot_data.join("memospot.yaml");
    let mut current_config = init::config(&config_path);
    let initial_config = current_config.clone();

    let locale = current_config
        .memospot
        .window
        .locale
        .clone()
        .unwrap_or_default();
    reload(locale.as_str());
    init::setup_logger(&current_config, &memospot_data);

    // Effective Memos settings for the running server, including debug-only
    // overrides that never enter the current configuration.
    let mut effective_memos = current_config.memos.clone();
    #[cfg(debug_assertions)]
    apply_debug_overrides(&mut effective_memos);

    // Cleanup orphaned Memos processes using the effective startup port.
    // Recovery runs here, before port resolution below replaces it.
    let managed_memos_server =
        crate::managed_server::ManagedMemosServer::system(memospot_data.clone());
    managed_memos_server.recover_orphaned(&effective_memos);

    let effective_port = init::memos_port(&effective_memos);
    effective_memos.port = Some(effective_port);
    #[cfg(not(debug_assertions))]
    {
        // Persist the resolved port in the current configuration, as before.
        // In debug builds the port override is runtime-only and must not
        // reach the configuration file.
        current_config.memos.port = Some(effective_port);
    }

    let memos_data = init::memos_data(&effective_memos, &memospot_data);
    let memos_db_file = init::database(&effective_memos, &memos_data);
    let server_target = remote::resolve_server_target(&current_config, effective_port);
    if server_target.is_invalid() {
        warn!(
            "invalid remote server URL: {}. Memospot will start in recovery mode",
            server_target.display()
        );
    }

    info!("Memos data directory: {}", memos_data.to_string_lossy());
    info!("Memos URL: {}", server_target.display());

    info!("Starting Memospot.");
    info!("Memospot data path: {}", memospot_data.to_string_lossy());

    let memospot_bin = env::current_exe().unwrap();
    let memospot_cwd = memospot_bin.parent().unwrap().to_path_buf();

    init::set_env_vars(&current_config);

    let mut tauri_ctx = tauri::generate_context!();

    let app_version = tauri_ctx.package_info().version.to_string();
    let user_agent = current_config.memospot.remote.user_agent.as_deref()
        .filter(|v| !v.is_empty() && current_config.memospot.remote.enabled.unwrap_or_default())
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            format!("Mozilla/5.0 (x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Memospot/{}", app_version)
        });
    warn!("WebView user agent: {}", user_agent);

    let should_run_updater =
        updater::is_enabled(&current_config) && updater::should_run(&current_config);
    if should_run_updater {
        let unix_time_now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        current_config.memospot.updater.last_check = Some(unix_time_now);
    }

    let memos_bin = init::find_memos(&effective_memos, &memospot_data, &memospot_cwd);

    let runtime = RuntimeContext {
        paths: RuntimePaths {
            memos_bin,
            memos_data,
            memos_db_file,
            memospot_bin,
            memospot_config_file: config_path.clone(),
            memospot_cwd,
            memospot_data,
        },
        active_server: ActiveServer {
            target: server_target,
            user_agent,
        },
        memos: effective_memos,
    };

    let main_title = match &runtime.active_server.target {
        ServerTarget::Managed { .. } => {
            #[cfg(debug_assertions)]
            let title = "Memospot - DEBUG";
            #[cfg(not(debug_assertions))]
            let title = "Memospot";
            title.to_string()
        }
        ServerTarget::Remote { url } => {
            let url = url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches("/");
            info!("running in client mode for `{url}`. Memos server will not be started");
            format!("Memospot - {url}")
        }
        ServerTarget::Invalid { display, .. } => {
            info!("running in recovery mode for invalid server target `{display}`");
            "Memospot".to_string()
        }
    };

    let windows = &mut tauri_ctx.config_mut().app.windows;
    let main_config = WindowConfig {
        label: Window::Main.to_string(),
        title: main_title,
        url: tauri::WebviewUrl::App(Route::Loader.into()),
        user_agent: Some(runtime.active_server.user_agent.clone()),
        // Created in setup so the canvas initialization script can run
        // before the first paint of every page, including Memos.
        create: false,
        // Pass drag-and-drop events to the webview, except on Linux: WebKitGTK
        // withholds dropped files from the page, so they are forwarded natively.
        drag_drop_enabled: cfg!(target_os = "linux"),
        incognito: cfg!(debug_assertions),
        // Prevent theme flashing on release builds.
        // The frontend code calls getCurrentWebviewWindow().show() after configuring the theme.
        visible: cfg!(debug_assertions),
        // Doesn't work as it relies on injecting a polyfill, and we are redirecting to the server.
        // The zoom hotkeys are handled via menu accelerators instead.
        zoom_hotkeys_enabled: false,
        ..Default::default()
    }
    .restore_window_state(&current_config);
    match main_window_position(windows.as_slice()) {
        Some(position) => windows[position] = main_config,
        None => windows.push(main_config),
    }

    let maximized = current_config.memospot.window.maximized.unwrap_or_default();
    let config = ConfigStore::new(current_config, initial_config, config_path);
    let managed_memos_server = managed_memos_server.bind(runtime.clone());
    let app_state = AppState {
        runtime,
        managed_memos_server,
        config: config.clone(),
        memos_version: Arc::new(RwLock::new(None)),
        zoom_level: Arc::new(RwLock::new(1.0)),
        window_states: crate::window_state::WindowStateQueue::new(config, maximized),
        paste: crate::runtime_config::PasteImageState::default(),
    };

    if app_state.runtime.active_server.target.is_managed() {
        let managed_memos_server_ = app_state.managed_memos_server.clone();
        let current_ = app_state.config.snapshot().current;
        // Start migrates the database before spawning, under the same
        // starting state shutdown waits on (see `BoundManagedMemosServer::start`).
        async_runtime::spawn(async move {
            managed_memos_server_
                .start(&current_)
                .await
                .expect_dialog(fl!("panic-failed-to-spawn-memos"));
        });
    }

    // Allowing plain `http` for remote URLs is not desirable, but only macOS restricts it.
    // This is used to keep the behavior consistent across platforms.
    #[cfg(target_os = "macos")]
    {
        if let Some(url) = app_state.runtime.active_server.target.url() {
            match url::Url::parse(url) {
                Ok(parsed_url) => match parsed_url.host() {
                    Some(domain) => {
                        let domain = domain.to_string();
                        debug!("macOS exception domain: {domain}");
                        tauri_ctx.config_mut().bundle.macos.exception_domain = Some(domain);
                    }
                    None => warn!("macOS exception domain: target URL has no host"),
                },
                Err(error) => {
                    warn!("macOS exception domain: failed to parse target URL: {error}");
                }
            }
        }
    }

    let config_store = app_state.config.clone();
    let readiness_url = app_state
        .runtime
        .active_server
        .target
        .url()
        .and_then(|url| url::Url::parse(url).ok());
    let memos_version = app_state.memos_version.clone();
    let tauri_app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            app.get_webview_window(Window::Main.into())
                .map(|w| w.set_focus().ok());
        }))
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            cmd::get_server_state,
            cmd::get_theme,
            cmd::get_reduce_animation_status,
            cmd::get_locale_preference,
            cmd::get_effective_locale,
            cmd::set_locale,
            cmd::normalize_remote_url,
            cmd::ping_memos,
            cmd::get_env,
            cmd::get_config,
            cmd::get_default_config,
            cmd::set_config,
            cmd::path_exists,
            cmd::zoom_in,
            cmd::zoom_out,
            cmd::reset_zoom,
            cmd::toggle_menu_bar,
            cmd::open_settings,
            cmd::restart_app,
            #[cfg(target_os = "linux")]
            paste_image::request_paste_image,
        ])
        .on_page_load(move |webview, payload| {
            // Register shortcuts via JS injected on each page load.
            //
            // This ensures shortcuts like Ctrl+H, Ctrl+, and Numpad zoom still work
            // even when the native menu bar and its accelerators are hidden.
            if matches!(payload.event(), PageLoadEvent::Finished) {
                static POLYFILL: &str =
                    include_str!(concat!(env!("OUT_DIR"), "/shortcut_polyfill.js"));
                webview.eval(POLYFILL).ok();

                #[cfg(target_os = "linux")]
                crate::paste_image::inject_polyfill(webview);
                #[cfg(target_os = "linux")]
                webview.eval(crate::drop_files::POLYFILL).ok();

                let inject_reduce_animation_polyfill = config_store
                    .snapshot()
                    .current
                    .memospot
                    .window
                    .reduce_animation
                    .unwrap_or(false);

                if inject_reduce_animation_polyfill {
                    static REDUCE_MOTION_POLYFILL: &str =
                        include_str!("polyfills/reduce_animation.js");
                      webview.eval(REDUCE_MOTION_POLYFILL).ok();
                    if cfg!(debug_assertions) {
                        webview.eval("console.warn('Memospot reduce_motion polyfill loaded successfully.');").ok();
                    }
                }
            }
        })
        .setup(move |app| {
            let app_handle = app.handle();

            build_main_window(app_handle)
                .unwrap_or_else(|error| panic_dialog!("failed to build main window: {}", error));

            // Remove the updater plugin to use custom logic.
            app_handle.remove_plugin("tauri-plugin-updater");

            let app_handle_ = app_handle.clone();
            app.listen(event::SHORTCUT_EVENT, move |shortcut_event| {
                event::handle_shortcut_event(&app_handle_, shortcut_event.payload());
            });

            // The menu must be set at the application level to also work in macOS.
            app.set_menu(menu::build(app_handle)?)?;

            // Single owner of the version handoff: poll once, store the
            // version, and update the menu immediately on delivery.
            // Skipped for invalid targets and when the server never becomes ready.
            if let Some(readiness_url) = readiness_url {
                let version_handle = app_handle.clone();
                async_runtime::spawn(async move {
                    if let Some(version) = memos_api::wait_api_ready(&readiness_url).await {
                        *memos_version.write().expect("version lock poisoned") =
                            Some(version.clone());
                        menu::update_memos_version_entry(&version_handle, &version);
                    }
                });
            }

            if should_run_updater {
                debug!("starting updater");
                updater::spawn(app_handle);
            }

            Ok(())
        })
        .build(tauri_ctx)
        .unwrap_or_else(|error| panic_dialog!("failed to build Tauri application: {}", error));

    tauri_app.run(handle_run_events);
}
