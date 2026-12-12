use crate::fl;
use crate::runtime_config::AppState;
use config::Config;
use jiff::Timestamp;
use log::{debug, error, info, warn};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, Runtime, async_runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

const LATEST_RELEASE_URL: &str = "https://github.com/memospot/memospot/releases/latest";

/// Whether the updater is enabled for the given sandbox state.
///
/// True if not explicitly disabled by the user and not running in a
/// Flatpak sandbox. Pure: the caller supplies the Flatpak detection.
pub fn enabled_for(config: &Config, is_flatpak: bool) -> bool {
    let is_enabled = config
        .memospot
        .updater
        .enabled
        .is_some_and(|enabled| enabled && !is_flatpak);
    debug!("enabled: {is_enabled}");
    is_enabled
}

/// Whether the check interval has elapsed at the given time.
///
/// Pure: the caller supplies the current Unix time in seconds.
pub fn due_at(config: &Config, now_secs: u64) -> bool {
    let check_interval_config = config
        .memospot
        .updater
        .check_interval
        .clone()
        .unwrap_or_default();
    let check_interval = check_interval_config
        .parse::<humantime::Duration>()
        .unwrap_or_default()
        .as_secs();

    let last_check_config = config.memospot.updater.last_check.unwrap_or_default();
    let last_check = Duration::from_secs(last_check_config).as_secs();

    let unix_time_now = now_secs;

    let timestamp = Timestamp::from_second(last_check as i64).unwrap_or_default();
    let datefmt = timestamp.strftime("%Y-%m-%d %H:%M:%S");

    debug!("last check: {datefmt} UTC");
    debug!("check interval: {check_interval}");

    let should_run = check_interval > 0 && last_check + check_interval < unix_time_now;

    debug!("should run: {should_run}");
    should_run
}

/// Initialize the updater in the background.
pub fn spawn<R: Runtime>(app: &AppHandle<R>) {
    let app_ = app.clone();
    async_runtime::spawn(async move {
        if let Err(e) = update(app_).await {
            error!("failed with error {e}");
        };
    });
}

pub fn manual_check<R: Runtime>(app: AppHandle<R>) {
    async_runtime::spawn(async move {
        match update(app.clone()).await {
            Err(e) => error!("failed with error {e}"),
            Ok(update_available) => {
                if !update_available {
                    app.dialog()
                        .message(fl!("dialog-update-no-update"))
                        .kind(MessageDialogKind::Info)
                        .title(if cfg!(target_os = "linux") {
                            "".into()
                        } else {
                            fl!("dialog-generic-info")
                        })
                        .blocking_show();
                }
            }
        }
    });
}

/// Run the shutdown sequence before the installer launches.
///
/// The plugin invokes the hook from inside the async runtime, where a
/// nested `block_on` panics. `block_in_place` moves the current worker
/// to the blocking pool and lets the runtime spawn a replacement, so
/// runtime tasks the shutdown awaits can still be polled. A
/// persistence failure is logged and never blocks the install.
pub(crate) fn shutdown_before_update(state: &AppState) {
    let result = tokio::task::block_in_place(|| async_runtime::block_on(state.shutdown()));
    if let Err(error) = result {
        error!("failed to persist configuration before update installation: {error}");
    }
}

/// Check for updates and prompt the user to install them.
async fn update<R: Runtime>(app: AppHandle<R>) -> tauri_plugin_updater::Result<bool> {
    debug!("auto-updater is starting");
    let state_ = (*app.state::<AppState>()).clone();
    let shutdown_ran = Arc::new(AtomicBool::new(false));
    let shutdown_ran_ = shutdown_ran.clone();
    let updater = app
        .updater_builder()
        .on_before_exit(move || {
            info!("preparing to install update");
            shutdown_ran_.store(true, Ordering::SeqCst);
            shutdown_before_update(&state_);
        })
        .build()?
        .check()
        .await?;

    let Some(update) = updater else {
        info!("no update available");
        return Ok(false);
    };

    let new_version = update.version.to_owned();
    let user_confirmed = app
        .dialog()
        .message(fl!("dialog-update-message", version = new_version.clone()).as_str())
        .title(if cfg!(target_os = "linux") {
            "".into()
        } else {
            fl!("dialog-update-title")
        })
        .buttons(MessageDialogButtons::OkCancel)
        .blocking_show();
    if !user_confirmed {
        warn!("user declined update download");
        return Ok(true);
    }

    info!("downloading update…");
    let mut downloaded = 0;
    let update_install = update
        .download_and_install(
            |chunk_length, content_length| {
                downloaded += chunk_length;
                info!("downloaded {downloaded} from {content_length:?}");
            },
            || {
                info!("download finished");
            },
        )
        .await;
    if let Err(e) = update_install {
        error!("failed to auto update to version {new_version}: {e}");
        let user_confirmed = app
            .dialog()
            .message(
                fl!(
                    "dialog-update-manually-prompt",
                    version = new_version,
                    error = e.to_string()
                )
                .as_str(),
            )
            .title(if cfg!(target_os = "linux") {
                "".into()
            } else {
                fl!("dialog-update-failed-title")
            })
            .buttons(MessageDialogButtons::OkCancel)
            .blocking_show();
        if user_confirmed {
            app.opener().open_url(LATEST_RELEASE_URL, None::<&str>).ok();
        }
        if shutdown_ran.load(Ordering::SeqCst) {
            warn!("update installation failed after shutdown; restarting application");
            app.request_restart();
        }
        return Ok(true);
    }

    info!("update installed, restarting application");
    app.request_restart();
    Ok(true)
}
