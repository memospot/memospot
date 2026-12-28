mod backup_manager;
mod cmd;
#[cfg(target_os = "linux")]
mod drop_files;
mod event;
mod i18n;
mod init;
mod managed_server;
mod memos_api;
mod memos_log;
mod menu;
// The server updater consumes the paired operations; the
// database-only backup is also wired into pre-migration setup.
#[allow(dead_code)]
mod paired_backup;
mod paste_image;
#[cfg(target_os = "linux")]
mod paste_image_gtk;
mod paths;
mod readiness;
mod remote;
mod route;
mod runtime_config;
mod server_restart;
mod server_status;
mod server_updater;
mod sqlite;
mod startup;
mod updater;
mod user_path;
mod webview;
mod whole_server;
mod window;
mod window_ext;
mod window_state;
mod zip;

use crate::event::handle_run_events;
use crate::remote::ServerTarget;
use crate::route::Route;
use crate::runtime_config::{AppState, ConfigStore, ServerSpawnFailure};
use crate::window::{Window, build_main_window, main_window_position};
use dialog::*;
use i18n::*;
use log::{debug, info, warn};
use std::env;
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

    let mut tauri_ctx = tauri::generate_context!();
    let app_version = tauri_ctx.package_info().version.to_string();

    let memospot_data = init::resolve_data_path(APP_DATA_DIR_NAME);
    let memospot_cwd = env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let managed_memos_server =
        crate::managed_server::ManagedMemosServer::system(memospot_data.clone());
    let managed_memos_server_ = managed_memos_server.clone();
    let memospot_data_ = memospot_data.clone();
    let ports = startup::Ports {
        load_config: Box::new(move |path| {
            let config = init::load_config(path)?;
            let locale = config.memospot.window.locale.clone().unwrap_or_default();
            reload(locale.as_str());
            init::setup_logger(&config, &memospot_data_);
            Ok(config)
        }),
        find_free_port: Box::new(portpicker::find_free_port),
        recover_orphaned: Box::new(move |memos| managed_memos_server_.recover_orphaned(memos)),
    };
    let plan = startup::resolve(startup::StartupInputs {
        memospot_data,
        memospot_cwd,
        app_version,
        now_secs: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        is_flatpak: env::var("FLATPAK_ID").is_ok_and(|v| !v.is_empty()),
        is_debug: cfg!(debug_assertions),
        ports,
    })
    .unwrap_or_else(|error| match error {
        startup::StartupError::DataDirectoryCreate { path, error } => {
            Err::<startup::StartupPlan, String>(error).expect_dialog(fl!(
                "panic-failed-to-create-data-directory",
                dir = path.to_string_lossy()
            ))
        }
        startup::StartupError::DataDirectoryIsFile { path } => {
            panic_dialog!(fl!(
                "panic-data-directory-is-a-file",
                dir = path.to_string_lossy()
            ))
        }
        startup::StartupError::DataDirectoryNotWritable { path, error } => {
            panic_dialog!(fl!(
                "panic-data-directory-is-not-writable",
                dir = path.to_string_lossy(),
                error = error
            ))
        }
        startup::StartupError::ConfigFileCreate { error, .. } => {
            Err::<startup::StartupPlan, String>(error)
                .expect_dialog(fl!("panic-config-unable-to-create"))
        }
        startup::StartupError::ConfigIsDirectory { path } => {
            panic_dialog!(fl!(
                "panic-config-is-not-a-file",
                path = path.to_string_lossy()
            ))
        }
        startup::StartupError::ConfigNotWritable { path, error } => {
            panic_dialog!(fl!(
                "panic-config-is-not-writable",
                file = path.to_string_lossy(),
                error = error
            ))
        }
        startup::StartupError::CustomMemosDataDirectory { path } => {
            panic_dialog!(fl!(
                "panic-unable-to-resolve-custom-data-directory",
                dir = path.to_string_lossy()
            ))
        }
        startup::StartupError::DatabaseFileNotWritable { path, error } => {
            panic_dialog!(fl!(
                "panic-database-file-is-not-writable",
                file = path.to_string_lossy(),
                error = error
            ))
        }
        startup::StartupError::NoFreePort => {
            panic_dialog!(fl!("panic-portpicker-error"))
        }
        startup::StartupError::MemosBinaryNotFound => {
            panic_dialog!(fl!("panic-unable-to-find-memos-binary"))
        }
        startup::StartupError::OrphanedServerUnterminable {
            port,
            pid,
            executable,
            config_path,
        } => {
            panic_dialog!(fl!(
                "panic-orphaned-server-unterminable",
                port = port.to_string(),
                pid = pid.to_string(),
                executable = executable.to_string_lossy(),
                config = config_path.to_string_lossy()
            ))
        }
    });
    let startup::StartupPlan {
        runtime,
        initial_config,
        current_config,
        updater_due: should_run_updater,
        updater_journal,
        main_title,
        unmanaged_responder_port,
    } = plan;
    let recovery_required_plan = updater_journal.requires_recovery();

    init::set_env_vars(&current_config);

    match &runtime.active_server.target {
        ServerTarget::Invalid { display, .. } => {
            warn!("invalid remote server URL: {display}. Memospot will start in recovery mode")
        }
        ServerTarget::InvalidBinary { path } => warn!(
            "invalid configured Memos binary path: {path}. Memospot will start in recovery mode"
        ),
        ServerTarget::Managed { .. } | ServerTarget::Remote { .. } => {}
    }
    info!(
        "Memos data directory: {}",
        runtime.paths.memos_data.to_string_lossy()
    );
    match &runtime.active_server.target {
        ServerTarget::Managed { url } | ServerTarget::Remote { url } => {
            info!("Memos URL: {url}");
        }
        ServerTarget::Invalid { display, .. } => info!("Memos URL: {display}"),
        ServerTarget::InvalidBinary { path } => info!("Memos binary: {path}"),
    }
    info!("Starting Memospot.");
    info!(
        "Memospot data path: {}",
        runtime.paths.memospot_data.to_string_lossy()
    );
    warn!("WebView user agent: {}", runtime.active_server.user_agent);
    match &runtime.active_server.target {
        ServerTarget::Remote { url } => {
            let url = url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches("/");
            info!("running in client mode for `{url}`. Memos server will not be started");
        }
        ServerTarget::Invalid { display, .. } => {
            info!("running in recovery mode for invalid server target `{display}`");
        }
        ServerTarget::InvalidBinary { path } => {
            info!("running in recovery mode for invalid Memos binary path `{path}`");
        }
        ServerTarget::Managed { .. } => {}
    }

    if let Some(prev_port) = unmanaged_responder_port {
        let new_port = runtime.memos.port.unwrap_or_default();
        warn_dialog!(fl!(
            "warn-unmanaged-memos-responder",
            prev_port = prev_port.to_string(),
            new_port = new_port.to_string()
        ));
    }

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

    let config = ConfigStore::new(
        current_config,
        initial_config,
        runtime.paths.memospot_config_file.clone(),
    );
    let journal_data_dir = runtime.paths.memospot_data.clone();
    let runtime = std::sync::Arc::new(std::sync::RwLock::new(runtime));
    let managed_memos_server = managed_memos_server.bind(runtime);
    let app_state = AppState::new(managed_memos_server, config);

    if recovery_required_plan {
        // An active install journal blocks spawning an
        // unconfirmed binary: the updater screen's recovery
        // retry is the only path forward (no panic-dialog loop).
        let journal_paths = crate::server_updater::updater_paths(&journal_data_dir);
        app_state.set_server_recovery_required(true);
        app_state
            .server_status
            .record_spawn_failure(ServerSpawnFailure {
                path: journal_paths.active_binary.to_string_lossy().into_owned(),
                error: format!(
                    "Memos server update recovery is required (install journal at {}); \
                 open Update Memos Server from the app menu to recover",
                    journal_paths.journal_file.display()
                ),
            });
    }

    // Captured for the setup spawn below: the managed start
    // runs only in the surviving instance (after single-instance
    // arbitration in setup), sequenced after the backup
    // temporary sweep so the sweep can never unlink a temp this
    // process is writing, and a second instance's resolve can
    // never unlink the surviving instance's temp either.
    let managed_memos_server_ = app_state.managed_memos_server.clone();
    let current_ = app_state.config.snapshot().current;
    let start_server_status_ = app_state.server_status.clone();
    let memos_bin = app_state
        .runtime_snapshot()
        .paths
        .memos_bin
        .to_string_lossy()
        .into_owned();
    let start_managed_server = app_state
        .runtime_snapshot()
        .active_server
        .target
        .is_managed()
        && !recovery_required_plan;

    // Allowing plain `http` for remote URLs is not desirable, but only macOS restricts it.
    // This is used to keep the behavior consistent across platforms.
    #[cfg(target_os = "macos")]
    {
        let runtime_snapshot = app_state.runtime_snapshot();
        if let Some(url) = runtime_snapshot.active_server.target.url() {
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
        .runtime_snapshot()
        .active_server
        .target
        .url()
        .and_then(|url| url::Url::parse(url).ok());
    let server_status_ = app_state.server_status.clone();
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
            cmd::get_spawn_failure,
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
            cmd::restart_memos_server,
            server_updater::commands::get_server_updater_state,
            server_updater::commands::list_server_updater_releases,
            server_updater::commands::resolve_server_updater_asset,
            server_updater::commands::start_server_updater_install,
            server_updater::commands::adopt_bundled_server,
            server_updater::commands::confirm_server_updater_unverified,
            server_updater::commands::cancel_server_updater_install,
            server_updater::commands::rollback_server_updater,
            server_updater::commands::recover_server_updater,
            server_updater::commands::set_server_updater_source,
            server_updater::commands::set_server_updater_glob,
            backup_manager::commands::open_backup_manager,
            backup_manager::commands::get_backup_manager_state,
            backup_manager::commands::list_backups,
            backup_manager::commands::verify_backup,
            backup_manager::commands::create_backup,
            backup_manager::commands::restore_backup,
            backup_manager::commands::delete_backup,
            backup_manager::commands::cancel_backup_operation,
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

            // Deferred journal housekeeping, after single-instance
            // arbitration (setup runs only in the surviving
            // instance): auto-clear deletion and the staging and
            // adopt-aside sweeps never race a live session from a
            // second instance's startup resolve.
            {
                let paths = crate::server_updater::updater_paths(&journal_data_dir);
                let backups_dir = crate::whole_server::backups_dir_for(
                    &app_handle.state::<AppState>(),
                    &journal_data_dir,
                );
                let auto_clear =
                    matches!(updater_journal, startup::UpdaterJournalPlan::AutoClear);
                tauri::async_runtime::spawn(async move {
                    if auto_clear {
                        let _ = crate::server_updater::journal::delete_journal(&paths).await;
                    }
                    // Staging from a kill during download leaves
                    // no journal, so the sweep is unconditional;
                    // only the auto-clear deletion is conditional.
                    crate::server_updater::journal::sweep_staging(&paths).await;
                    crate::server_updater::journal::sweep_adopt_asides(&paths).await;
                    // Incomplete backup temporaries from a kill
                    // mid-creation likewise leave no journal. The
                    // managed start below writes its pre-migration
                    // temp through the same name, so it runs only
                    // after this sweep completes.
                    crate::paired_backup::sweep_backup_temporaries(&backups_dir).await;
                    if start_managed_server {
                        // Start migrates the database before
                        // spawning, under the same starting state
                        // shutdown waits on (see
                        // `BoundManagedMemosServer::start`). A fatal
                        // migration failure keeps the historical
                        // panic dialog, not a recorded spawn
                        // failure. Spawn exhaustion records the
                        // failure the loader reads.
                        if let Err(error) = managed_memos_server_.start(&current_).await {
                            match error {
                                crate::managed_server::StartError::Migration(fatal) => {
                                    fatal.panic_dialog();
                                }
                                crate::managed_server::StartError::Spawn(error) => {
                                    let error = format!("{error:#}");
                                    warn!("failed to spawn Memos server: {error}");
                                    start_server_status_.record_spawn_failure(
                                        ServerSpawnFailure {
                                            path: memos_bin,
                                            error,
                                        },
                                    );
                                }
                            }
                        }
                    }
                });
            }

            // Single owner of the version handoff: the shared
            // post-ready routine polls once, stores the version,
            // and updates the menu immediately on delivery. Skipped
            // for invalid targets and when the server never becomes
            // ready. The cold path discards the typed outcome: the
            // loader reads the recorded spawn failure itself.
            if let Some(readiness_url) = readiness_url.filter(|_| !recovery_required_plan) {
                let version_handle = app_handle.clone();
                async_runtime::spawn(async move {
                    let _ = crate::readiness::await_ready(
                        &version_handle,
                        &server_status_,
                        &readiness_url,
                    )
                    .await;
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
