//! Update checks and installation.
//!
//! [`check_for_updates`] owns the flow decisions and carries them out
//! through [`UpdateEffects`]. The production adapter is
//! [`TauriUpdateEffects`]; tests substitute a recording adapter at the
//! same seam, so installation outcomes stay covered without a real
//! updater plugin, dialogs, or installer.

#[cfg(test)]
mod tests;

use crate::fl;
use crate::runtime_config::AppState;
use config::Config;
use jiff::Timestamp;
use log::{debug, error, info, warn};
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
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
    spawn_check(app.clone(), false);
}

/// Run a manual update check.
pub fn manual_check<R: Runtime>(app: AppHandle<R>) {
    spawn_check(app, true);
}

fn spawn_check<R: Runtime>(app: AppHandle<R>, is_manual_check: bool) {
    async_runtime::spawn(async move {
        let effects = TauriUpdateEffects::new(app);
        if let Err(e) = check_for_updates(&effects, is_manual_check).await {
            error!("failed with error {e}");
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

pub(crate) type UpdateFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Host effects the update flow needs.
///
/// [`check_for_updates`] owns every decision: when to prompt, when to
/// show the no-update and check-failed messages, and when to restart.
/// Implementations only carry those decisions out against the real
/// updater plugin,
/// dialogs, and opener, or record them in tests. Checking stashes any
/// available update inside the implementation, and
/// `install_available` consumes that stash; `shutdown_ran` then tells
/// the flow whether the shutdown hook already ran during the install
/// attempt, so a failed install can restart the current version.
pub(crate) trait UpdateEffects: Send + Sync {
    /// Check for an update, stashing it for `install_available`.
    /// Returns the available version, or `None` when none is.
    fn find_available(&self) -> UpdateFuture<'_, Result<Option<String>, String>>;
    /// Ask whether to download and install `version` now.
    fn confirm_install(&self, version: &str) -> bool;
    /// Download and install the update stashed by `find_available`.
    fn install_available(&self) -> UpdateFuture<'_, Result<(), String>>;
    /// Offer the release page manually after installing `version`
    /// failed with `error`. Returns whether the user accepted.
    fn confirm_manual_install(&self, version: &str, error: &str) -> bool;
    /// Tell the user that no update is available.
    fn show_no_update(&self);
    /// Tell the user that checking failed with `error`. The flow only
    /// invokes this for manual checks, then still returns the error.
    fn show_check_failed(&self, error: &str);
    /// Open the latest release page, best effort.
    fn open_release_page(&self);
    /// Whether the shutdown hook already ran for this install attempt.
    fn shutdown_ran(&self) -> bool;
    /// Restart the application in place.
    fn restart(&self);
}

/// Production [`UpdateEffects`] adapter over a Tauri app handle.
///
/// Owns the updater plugin interaction, the dialogs, the opener, the
/// shutdown hook state, and restart calls, so the flow in
/// [`check_for_updates`] never touches `AppHandle` directly.
struct TauriUpdateEffects<R: Runtime> {
    app: AppHandle<R>,
    pending: Mutex<Option<tauri_plugin_updater::Update>>,
    shutdown_ran: Arc<AtomicBool>,
}

impl<R: Runtime> TauriUpdateEffects<R> {
    fn new(app: AppHandle<R>) -> Self {
        Self {
            app,
            pending: Mutex::new(None),
            shutdown_ran: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl<R: Runtime> UpdateEffects for TauriUpdateEffects<R> {
    fn find_available(&self) -> UpdateFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            let state_ = (*self.app.state::<AppState>()).clone();
            let shutdown_ran_ = self.shutdown_ran.clone();
            let update = self
                .app
                .updater_builder()
                .on_before_exit(move || {
                    info!("preparing to install update");
                    shutdown_ran_.store(true, Ordering::SeqCst);
                    shutdown_before_update(&state_);
                })
                .build()
                .map_err(|e| e.to_string())?
                .check()
                .await
                .map_err(|e| e.to_string())?;

            let Some(update) = update else {
                return Ok(None);
            };
            let version = update.version.to_owned();
            *self.pending.lock().expect("pending update lock poisoned") = Some(update);
            Ok(Some(version))
        })
    }

    fn confirm_install(&self, version: &str) -> bool {
        self.app
            .dialog()
            .message(fl!("dialog-update-message", version = version).as_str())
            .title(if cfg!(target_os = "linux") {
                "".into()
            } else {
                fl!("dialog-update-title")
            })
            .buttons(MessageDialogButtons::OkCancel)
            .blocking_show()
    }

    fn install_available(&self) -> UpdateFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let pending = self
                .pending
                .lock()
                .expect("pending update lock poisoned")
                .take();
            let Some(update) = pending else {
                return Err("no update pending installation".to_string());
            };

            let mut downloaded = 0;
            update
                .download_and_install(
                    |chunk_length, content_length| {
                        downloaded += chunk_length;
                        info!("downloaded {downloaded} from {content_length:?}");
                    },
                    || {
                        info!("download finished");
                    },
                )
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn confirm_manual_install(&self, version: &str, error: &str) -> bool {
        self.app
            .dialog()
            .message(
                fl!(
                    "dialog-update-manually-prompt",
                    version = version,
                    error = error
                )
                .as_str(),
            )
            .title(if cfg!(target_os = "linux") {
                "".into()
            } else {
                fl!("dialog-update-failed-title")
            })
            .buttons(MessageDialogButtons::OkCancel)
            .blocking_show()
    }

    fn show_no_update(&self) {
        self.app
            .dialog()
            .message(fl!("dialog-update-no-update"))
            .kind(MessageDialogKind::Info)
            .title(if cfg!(target_os = "linux") {
                "".into()
            } else {
                fl!("dialog-generic-info")
            })
            .blocking_show();
    }

    fn show_check_failed(&self, error: &str) {
        self.app
            .dialog()
            .message(fl!("dialog-update-check-failed", error = error).as_str())
            .kind(MessageDialogKind::Error)
            .title(if cfg!(target_os = "linux") {
                "".into()
            } else {
                fl!("dialog-generic-error")
            })
            .blocking_show();
    }

    fn open_release_page(&self) {
        self.app
            .opener()
            .open_url(LATEST_RELEASE_URL, None::<&str>)
            .ok();
    }

    fn shutdown_ran(&self) -> bool {
        self.shutdown_ran.load(Ordering::SeqCst)
    }

    fn restart(&self) {
        self.app.request_restart();
    }
}

/// Check for updates and prompt the user to install them.
///
/// Automatic and manual checks run this same flow; a manual check
/// additionally shows the no-update message when none is available
/// and a failure message when checking itself fails. Building or
/// checking for the update fails the flow with that error, after any
/// manual-check feedback; a failed installation is handled inside
/// the flow (manual prompt, then restart when the shutdown hook
/// already ran).
pub(crate) async fn check_for_updates(
    effects: &dyn UpdateEffects,
    is_manual_check: bool,
) -> Result<(), String> {
    debug!("auto-updater is starting");
    let new_version = match effects.find_available().await {
        Ok(Some(version)) => version,
        Ok(None) => {
            info!("no update available");
            if is_manual_check {
                effects.show_no_update();
            }
            return Ok(());
        }
        Err(error) => {
            if is_manual_check {
                effects.show_check_failed(&error);
            }
            return Err(error);
        }
    };

    if !effects.confirm_install(&new_version) {
        warn!("user declined update download");
        return Ok(());
    }

    info!("downloading update…");
    if let Err(e) = effects.install_available().await {
        error!("failed to auto update to version {new_version}: {e}");
        if effects.confirm_manual_install(&new_version, &e) {
            effects.open_release_page();
        }
        if effects.shutdown_ran() {
            warn!("update installation failed after shutdown; restarting application");
            effects.restart();
        }
        return Ok(());
    }

    info!("update installed, restarting application");
    effects.restart();
    Ok(())
}
