//! Hot restart of the managed Memos server.
//!
//! One shared operation behind the manual settings action and the
//! save-triggered apply: resolve the candidate runtime before
//! touching the old server, stop the old server, then purge, probe,
//! persist, rebind wholesale, start, and await readiness — with a
//! rollback funnel that restores the old snapshot on any failure
//! after the stop. Serialized by the single-flight operation lock
//! in `AppState` (the server-updater session claims the same lock)
//! and refused while a journal recovery-required block is active.

use crate::managed_server::StopOutcome;
use crate::paired_backup::StoppedProof;
use crate::readiness::{self, ReadyError};
use crate::remote::ServerTarget;
use crate::route::Route;
use crate::runtime_config::{AppState, RuntimeContext};
use crate::server_status::ServerStatus;
use crate::startup::{purge_demo_databases, resolve_runtime};
use crate::window::Window;
use config::Config;
use log::warn;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use ts_rs::TS;
use url::Url;

/// Outcome of one hot-restart operation, shared by the manual
/// action and the save-triggered apply.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
pub struct RestartMemosServerResult {
    /// Whether the candidate configuration is now running.
    pub restarted: bool,
    /// Whether the operation ended in a critical state (a survivor
    /// could not be stopped, or rollback itself failed) with the
    /// bound snapshot left for the manual action to retry.
    pub critical: bool,
    /// Human-readable failure detail when `restarted` is false.
    pub error: Option<String>,
    /// Whether the current configuration still diverges from the
    /// restart baseline after this operation.
    pub restart_required: bool,
}

/// Readiness seam for the restart operation: the production
/// adapter is the shared post-ready routine; tests substitute a
/// scripted adapter at this system seam (network) while every
/// other transition runs for real.
pub(crate) trait ReadyPort<R: tauri::Runtime>: Send + Sync {
    fn await_ready<'a>(
        &'a self,
        app: &'a tauri::AppHandle<R>,
        status: &'a ServerStatus,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>>;
}

struct ProductionReadyPort;

impl<R: tauri::Runtime> ReadyPort<R> for ProductionReadyPort {
    fn await_ready<'a>(
        &'a self,
        app: &'a tauri::AppHandle<R>,
        status: &'a ServerStatus,
        url: &'a Url,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>> {
        Box::pin(readiness::await_ready(app, status, url))
    }
}

fn failure(
    state: &AppState,
    critical: bool,
    error: impl Into<String>,
) -> RestartMemosServerResult {
    RestartMemosServerResult {
        restarted: false,
        critical,
        error: Some(error.into()),
        restart_required: state.config.restart_required_now(),
    }
}

/// Effective snapshot for resolution: debug overrides applied to a
/// clone of the configuration's Memos settings. The port stays the
/// configured one here; callers set the probed port before the
/// post-probe resolution, matching `resolve_runtime`'s contract.
pub(crate) fn effective_snapshot(config: &Config, is_debug: bool) -> Config {
    #[cfg(any(debug_assertions, test))]
    let mut snapshot = config.clone();
    #[cfg(not(any(debug_assertions, test)))]
    let snapshot = config.clone();
    #[cfg(any(debug_assertions, test))]
    if is_debug {
        crate::runtime_config::apply_debug_overrides(&mut snapshot.memos);
    }
    #[cfg(not(any(debug_assertions, test)))]
    let _ = is_debug;
    snapshot
}

pub(crate) fn target_not_managed_error(target: &ServerTarget) -> String {
    match target {
        ServerTarget::InvalidBinary { path } => {
            format!("Memos binary path is not usable: {path}")
        }
        ServerTarget::Remote { .. } => {
            "a remote Memos server is configured; the local server cannot be restarted"
                .to_string()
        }
        ServerTarget::Invalid { display, .. } => {
            format!("invalid remote server URL: {display}")
        }
        ServerTarget::Managed { .. } => "server target is not managed".to_string(),
    }
}

pub(crate) fn stop_refusal_error(outcome: &StopOutcome) -> String {
    match outcome {
        StopOutcome::SurvivorPossible => {
            "the previous Memos server is still running and could not be stopped".to_string()
        }
        StopOutcome::UnverifiedRefused => {
            "could not verify that the previous Memos server stopped".to_string()
        }
        StopOutcome::CleanStop { .. } => {
            "the previous Memos server stopped but its database checkpoint could not be verified"
                .to_string()
        }
        StopOutcome::VerifiedNotRunning => {
            "the previous Memos server could not be stopped".to_string()
        }
    }
}

/// Restart the managed server onto the current configuration.
///
/// Pre-stop validation failures (resolution errors, a non-managed
/// candidate target, a busy operation lock, an active recovery
/// block) leave the old server untouched. Failures after the stop
/// run the rollback funnel: stop any spawned-but-unready new
/// server, rebind the old snapshot, re-probe preferring its port,
/// start it, and readiness-check. The persisted candidate
/// configuration is never reverted; a successful apply absorbs
/// only its hot-tier fields into the restart baseline.
pub async fn restart_managed_server<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
) -> RestartMemosServerResult {
    restart_with_ready(
        app,
        state,
        &ProductionReadyPort,
        cfg!(debug_assertions),
        &|preferred| portpicker::find_free_port(preferred),
    )
    .await
}

/// The operation with its host seams injected, mirroring startup:
/// readiness probing, the debug-build flag, and the free-port
/// probe arrive as parameters so tests can script the release
/// branch and port-flip outcomes deterministically. Crate-visible
/// as the operation's test surface, like startup's injected ports.
pub(crate) async fn restart_with_ready<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    ready: &dyn ReadyPort<R>,
    is_debug: bool,
    probe_port: &(dyn Fn(u16) -> Option<u16> + Send + Sync),
) -> RestartMemosServerResult {
    let lock = state.server_operation_lock.clone();
    let Ok(_operation_guard) = lock.try_lock_owned() else {
        return failure(
            state,
            false,
            "another Memos server operation is already in progress",
        );
    };
    if state.is_server_recovery_required() {
        return failure(
            state,
            false,
            "Memos server recovery is required before a restart",
        );
    }

    let old_runtime = state.runtime_snapshot();
    let candidate_config = (*state.config.snapshot().current).clone();
    let baseline_config = (*state.config.restart_baseline_snapshot()).clone();
    let app_version = app.package_info().version.to_string();
    let memospot_data = old_runtime.paths.memospot_data.clone();
    let memospot_cwd = old_runtime.paths.memospot_cwd.clone();

    // Resolve and validate the candidate before stopping anything:
    // an invalid resolution leaves the old server running.
    let candidate_snapshot = effective_snapshot(&candidate_config, is_debug);
    let candidate_runtime = match resolve_runtime(
        &candidate_snapshot,
        &memospot_data,
        &memospot_cwd,
        &app_version,
        is_debug,
    ) {
        Ok(runtime) => runtime,
        Err(error) => return failure(state, false, error.to_string()),
    };
    if !candidate_runtime.active_server.target.is_managed() {
        return failure(
            state,
            false,
            target_not_managed_error(&candidate_runtime.active_server.target),
        );
    }

    let context = RestartContext {
        candidate_config: &candidate_config,
        candidate_snapshot: &candidate_snapshot,
        candidate_runtime: &candidate_runtime,
        baseline_config: &baseline_config,
        old_runtime: &old_runtime,
        memospot_data: &memospot_data,
        memospot_cwd: &memospot_cwd,
        app_version: &app_version,
        is_debug,
    };

    // Stop the old snapshot; a stopped proof is required to proceed.
    // A clean stop whose checkpoint could not be verified still
    // confirmed the old server exited, so it takes the rollback
    // funnel (restart the old snapshot) instead of stranding the
    // app with no server. A survivor or an unverified refusal
    // cannot be rolled back safely and simply reports the error.
    // A non-managed old snapshot's stop spawns nothing and never
    // resolves a recorded PID from a previous run: a verified
    // orphan startup deliberately left running (e.g. blocked
    // recovery under an invalid-binary target) would otherwise be
    // skipped and a second managed server spawned onto the same
    // database. Resolve that record first and refuse critically
    // unless it clears with ownership resolved.
    if !old_runtime.active_server.target.is_managed() {
        let recovery = state
            .managed_memos_server
            .recover_recorded_server(&old_runtime.memos)
            .await;
        if StoppedProof::from_recovery_outcome(&recovery).is_none() {
            return failure(
                state,
                true,
                format!(
                    "the previously recorded Memos server could not be verified \
                     stopped (recovery: {recovery:?}); restart refused"
                ),
            );
        }
    }

    let stop_outcome = state.managed_memos_server.stop_for_restart().await;
    if StoppedProof::from_stop_outcome(&stop_outcome).is_none() {
        let detail = stop_refusal_error(&stop_outcome);
        return match stop_outcome {
            StopOutcome::CleanStop { .. } => {
                rollback(app, state, &context, ready, probe_port, detail).await
            }
            // A survivor or an unverified refusal leaves ownership
            // unresolved with the old snapshot bound: critical,
            // exactly like the same outcomes inside rollback.
            _ => failure(state, true, detail),
        };
    }

    match apply_candidate(app, state, &context, ready, probe_port).await {
        Ok(probed_port) => {
            // Absorb only the hot tier (step-2 candidate with the
            // final probed port) into the baseline, inside the
            // store writer lock. Debug builds keep the configured
            // port in the baseline: the debug port override is
            // runtime-only and never enters configuration state.
            let mut applied = candidate_config.clone();
            if !is_debug {
                applied.memos.port = Some(probed_port);
            }
            state.config.absorb_hot_restart_baseline(&applied).await;
            reconcile_windows(app, &state.runtime_snapshot()).await;
            RestartMemosServerResult {
                restarted: true,
                critical: false,
                error: None,
                restart_required: state.config.restart_required_now(),
            }
        }
        Err(detail) => rollback(app, state, &context, ready, probe_port, detail).await,
    }
}

struct RestartContext<'a> {
    candidate_config: &'a Config,
    candidate_snapshot: &'a Config,
    candidate_runtime: &'a RuntimeContext,
    baseline_config: &'a Config,
    old_runtime: &'a RuntimeContext,
    memospot_data: &'a std::path::Path,
    memospot_cwd: &'a std::path::Path,
    app_version: &'a str,
    is_debug: bool,
}

/// Post-stop candidate apply: deferred purge, port re-probe and
/// persist, post-probe target-flip check, wholesale rebind, start,
/// readiness. Any failure returns its detail for the funnel; a
/// failure before the rebind leaves the old snapshot bound, a
/// failure after it leaves the new snapshot bound.
async fn apply_candidate<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    context: &RestartContext<'_>,
    ready: &dyn ReadyPort<R>,
    probe_port: &(dyn Fn(u16) -> Option<u16> + Send + Sync),
) -> Result<u16, String> {
    // A purge failure is a post-stop funnel failure like any
    // other: it aborts the candidate apply into rollback instead
    // of starting over an unpurged demo database.
    purge_demo_databases(
        &context.candidate_runtime.memos,
        &context.candidate_runtime.paths.memos_data,
    )
    .map_err(|error| format!("failed to remove demo database: {error}"))?;

    let preferred_port = context.candidate_runtime.memos.port.unwrap_or_default();
    let probed_port = probe_port(preferred_port)
        .ok_or_else(|| "no free port available for the Memos server".to_string())?;

    let mut final_snapshot = context.candidate_snapshot.clone();
    final_snapshot.memos.port = Some(probed_port);
    let final_runtime = resolve_runtime(
        &final_snapshot,
        context.memospot_data,
        context.memospot_cwd,
        context.app_version,
        context.is_debug,
    )
    .map_err(|error| error.to_string())?;
    // A probed port change that breaks the localhost-URL
    // equivalence is a failure, not a silent switch to remote.
    if !final_runtime.active_server.target.is_managed() {
        return Err(format!(
            "probing port {probed_port} would switch the server target; \
             restart aborted ({})",
            target_not_managed_error(&final_runtime.active_server.target)
        ));
    }

    // Persist the probed port into the current configuration only,
    // conditional on it still being the captured candidate value:
    // the baseline moves only on success absorption, and a save
    // that landed during the operation keeps its divergence. This
    // runs after the flip check: persisting before it would wedge
    // retries at the probed port when the flip fails. Debug builds
    // never persist the debug port into configuration state.
    if !context.is_debug {
        state
            .config
            .replace_current_port_if_unchanged(context.candidate_config.memos.port, probed_port)
            .await;
    }

    state.rebind_runtime(final_runtime.clone());
    state
        .managed_memos_server
        .start(context.baseline_config)
        .await
        .map_err(|error| error.to_string())?;
    state.server_status.clear_spawn_failure();

    let url = final_runtime
        .active_server
        .target
        .url()
        .and_then(|url| Url::parse(url).ok())
        .ok_or_else(|| "resolved server target has no URL".to_string())?;
    ready
        .await_ready(app, &state.server_status, &url)
        .await
        .map_err(|error| error.to_string())?;
    Ok(probed_port)
}

/// Rollback funnel for any failure after the old server stopped.
async fn rollback<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    context: &RestartContext<'_>,
    ready: &dyn ReadyPort<R>,
    probe_port: &(dyn Fn(u16) -> Option<u16> + Send + Sync),
    detail: String,
) -> RestartMemosServerResult {
    // Stop a spawned-but-unready new server first. A survivor or an
    // unverified stop there is critical: the new snapshot stays
    // bound and the manual action is the retry path.
    let stop_outcome = state.managed_memos_server.stop_for_restart().await;
    if matches!(
        stop_outcome,
        StopOutcome::SurvivorPossible | StopOutcome::UnverifiedRefused
    ) {
        return failure(
            state,
            true,
            format!(
                "{detail}; the new Memos server could not be stopped reliably \
                 and stays bound — retry the restart manually"
            ),
        );
    }

    // Rebind the old snapshot, re-probe preferring its port, then
    // start and readiness-check it.
    let old_runtime = context.old_runtime;
    state.rebind_runtime(old_runtime.clone());

    if !old_runtime.active_server.target.is_managed() {
        // The old state intentionally ran no local server; restoring
        // it is the rollback completing. Windows still reconnect
        // to the restored bound snapshot.
        reconcile_windows(app, &state.runtime_snapshot()).await;
        let restored = format!("{detail}; previous configuration restored");
        return failure(state, false, restored);
    }

    let old_port = old_runtime.memos.port.unwrap_or_default();
    let Some(probed_port) = probe_port(old_port) else {
        return failure(
            state,
            true,
            format!("{detail}; no free port available to restore the previous server"),
        );
    };
    if probed_port != old_port {
        // Re-resolve the old snapshot at the probed port and rebind
        // it wholesale; never patch selected fields of the bound
        // snapshot. The baseline config supplies the startup remote
        // settings the old runtime was resolved from. The saved
        // candidate configuration is never written here: rollback
        // restores the running server only, and the reported
        // divergence stays truthful against the untouched baseline.
        let mut old_snapshot = context.baseline_config.clone();
        old_snapshot.memos = old_runtime.memos.clone();
        old_snapshot.memos.port = Some(probed_port);
        match resolve_runtime(
            &old_snapshot,
            context.memospot_data,
            context.memospot_cwd,
            context.app_version,
            context.is_debug,
        ) {
            Ok(restored_runtime) => {
                // Mirror the apply-leg flip check: a probed port
                // that breaks the localhost equivalence must fail
                // critical with the old snapshot still bound (the
                // manual retry path stays available), never rebind
                // a remote target over the managed one.
                if !restored_runtime.active_server.target.is_managed() {
                    return failure(
                        state,
                        true,
                        format!(
                            "{detail}; restoring at port {probed_port} would switch \
                             the server target ({})",
                            target_not_managed_error(&restored_runtime.active_server.target)
                        ),
                    );
                }
                state.rebind_runtime(restored_runtime)
            }
            Err(error) => {
                return failure(
                    state,
                    true,
                    format!("{detail}; restoring the previous server failed: {error}"),
                );
            }
        }
    }

    if let Err(error) = state
        .managed_memos_server
        .start(context.baseline_config)
        .await
    {
        return failure(
            state,
            true,
            format!("{detail}; restoring the previous server failed: {error}"),
        );
    }
    state.server_status.clear_spawn_failure();

    let runtime_now = state.runtime_snapshot();
    let Some(url) = runtime_now
        .active_server
        .target
        .url()
        .and_then(|url| Url::parse(url).ok())
    else {
        return failure(
            state,
            true,
            format!("{detail}; restored previous server has no URL"),
        );
    };
    if let Err(error) = ready.await_ready(app, &state.server_status, &url).await {
        let _ = state.managed_memos_server.stop_for_restart().await;
        return failure(
            state,
            true,
            format!("{detail}; the restored previous server never became ready: {error}"),
        );
    }

    reconcile_windows(app, &state.runtime_snapshot()).await;
    failure(
        state,
        false,
        format!("{detail}; previous server configuration restored"),
    )
}

/// Reconnect every main-route window to the bound server.
///
/// Loader-route windows reload, re-running the loader flow against
/// freshly read server state. SPA windows reload, or navigate to
/// the same path/query (and fragment) on the rebound origin when
/// the port changed. No window changes route; the settings window
/// is not a main-route window and is left alone. Best-effort per
/// window: the server itself is already running the new snapshot.
pub(crate) async fn reconcile_windows<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    runtime: &RuntimeContext,
) {
    use tauri::Manager;
    // During shutdown the operation completes under the lock but
    // windows are going away; do not dispatch UI effects then.
    if app
        .try_state::<AppState>()
        .is_some_and(|state| state.is_shutting_down())
    {
        return;
    }
    let Some(new_url) = runtime
        .active_server
        .target
        .url()
        .and_then(|url| Url::parse(url).ok())
    else {
        return;
    };
    for (label, window) in app.webview_windows() {
        // Re-checked per window: `window.url()` is a blocking
        // main-thread round-trip, so a shutdown landing between
        // windows must stop dispatch before the next getter.
        if app
            .try_state::<AppState>()
            .is_some_and(|state| state.is_shutting_down())
        {
            return;
        }
        let Ok(current_url) = window.url() else {
            continue;
        };
        match reconnect_decision(&label, &current_url, &new_url) {
            Reconnect::Skip => {}
            Reconnect::Reload => {
                if let Err(error) = window.reload() {
                    warn!("failed to reload main window {label}: {error}");
                }
            }
            Reconnect::Navigate(target) => {
                // Carry the saved Memos theme to the new origin in a
                // port-agnostic cookie before leaving the old one;
                // the canvas init script reads it back at document
                // start on the rebound loopback origin (see
                // `canvas_theme.js`). Awaited (bounded): dispatching
                // without completion could lose the cookie write to
                // the navigation unload. Best effort: failure keeps
                // today's system-theme fallback on the new origin.
                carry_theme(&window).await;
                if let Err(error) = window.navigate(target) {
                    warn!(
                        "failed to navigate main window {label} to the rebound origin: {error}"
                    );
                }
            }
        }
    }
}

/// Script copying the saved Memos theme from local storage into a
/// short-lived port-agnostic carry cookie, run on the old origin
/// immediately before navigating to the rebound one. The init
/// script treats a fresh carry as outranking the target origin's
/// own (possibly stale) local storage, then consumes it. Only the
/// validated-by-rebind preference values are expected (`system`,
/// `default`, `default-dark`, `paper`); the init script
/// re-validates.
pub(crate) fn theme_carry_script() -> &'static str {
    "(function(){try{const t=localStorage.getItem('memos-theme'); \
     if(t){document.cookie='memospot-theme-carry='+encodeURIComponent(t)+'; path=/; max-age=120; SameSite=Lax';}}catch(e){} return 'ok';})()"
}

/// Run the theme-carry script and await its completion callback
/// (bounded), so the cookie write lands before navigation unloads
/// the old document. Any failure only loses the carry-over: the
/// new origin falls back to the system theme, as before.
async fn carry_theme<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    // Interior mutability keeps the callback `Fn` (the Tauri
    // signature): the sender is taken on first invocation.
    let done = std::sync::Arc::new(std::sync::Mutex::new(Some(done_tx)));
    let callback = move |_result: String| {
        if let Some(tx) = done
            .lock()
            .expect("theme carry channel lock poisoned")
            .take()
        {
            let _ = tx.send(());
        }
    };
    if let Err(error) = window.eval_with_callback(theme_carry_script(), callback) {
        warn!("failed to dispatch Memos theme carry-over: {error}");
        return;
    }
    if tokio::time::timeout(std::time::Duration::from_secs(2), done_rx)
        .await
        .is_err()
    {
        warn!("timed out carrying Memos theme to the rebound origin");
    }
}

/// What reconciliation does to one window, decided purely from its
/// label and current URL against the rebound server URL.
///
/// Crate-visible policy seam: the decision is the testable surface
/// of window reconciliation (real windows need a GUI runtime).
#[derive(Debug, PartialEq)]
pub(crate) enum Reconnect {
    /// Leave the window alone (settings window, or a target that
    /// cannot be retargeted onto the rebound origin).
    Skip,
    /// Reload in place (loader route, or same origin).
    Reload,
    /// Navigate to the same path/query/fragment on the new origin.
    Navigate(Url),
}

pub(crate) fn reconnect_decision(label: &str, current_url: &Url, new_url: &Url) -> Reconnect {
    if label == Window::Settings.as_str()
        || label == Window::ServerUpdater.as_str()
        || label == Window::BackupManager.as_str()
    {
        return Reconnect::Skip;
    }
    if current_url.path() == Route::Loader.text() || current_url.origin() == new_url.origin() {
        return Reconnect::Reload;
    }
    let mut target = current_url.clone();
    let mut navigate = target.set_scheme(new_url.scheme()).is_ok();
    navigate = navigate && target.set_host(new_url.host_str()).is_ok();
    navigate = navigate
        && match new_url.port_or_known_default() {
            Some(port) => target.set_port(Some(port)).is_ok(),
            None => target.set_port(None).is_ok(),
        };
    if navigate {
        Reconnect::Navigate(target)
    } else {
        Reconnect::Skip
    }
}

#[cfg(test)]
mod tests;
