//! Application-wide configuration state.
//!
//! [`AppState`] is the single Tauri-managed source of truth for the editable
//! configuration and the shared runtime snapshot derived from it at
//! startup (replaced wholesale by hot restart).

pub(crate) mod store;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests;

pub use store::ConfigStore;

use crate::remote::{RemoteUrlErrorKind, RemoteUrlResult, ServerTarget};
use crate::server_status::ServerStatus;
use config::Config;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use ts_rs::TS;

/// Runtime paths used throughout the app.
#[derive(TS, Debug, PartialEq, Clone, Serialize, Deserialize)]
pub struct RuntimePaths {
    /// Memos binary file path.
    pub memos_bin: PathBuf,
    /// Memos data directory path.
    pub memos_data: PathBuf,
    /// Memos database file path.
    ///
    /// File name can be one of:
    /// - memos_prod.db
    /// - memos_demo.db
    pub memos_db_file: PathBuf,
    /// Memospot configuration file path.
    pub memospot_config_file: PathBuf,
    /// Memospot current working directory path.
    pub memospot_cwd: PathBuf,
    /// Memospot data directory path.
    pub memospot_data: PathBuf,
}

/// Active server connection details of the running process.
#[derive(TS, Debug, PartialEq, Clone, Serialize, Deserialize)]
pub struct ActiveServer {
    /// Resolved server target. Invalid remote targets carry a redacted
    /// display value; invalid-binary targets carry the configured local path.
    pub target: ServerTarget,
    /// User-Agent header sent to Memos server.
    pub user_agent: String,
}

/// Startup-derived view of the running process.
///
/// Created during `run()` after the configuration file is loaded and all
/// derived values are calculated. It represents the active process, not every
/// subsequent edit to the current configuration. A hot restart
/// replaces the whole snapshot (see `AppState::rebind_runtime`);
/// the snapshot itself is never patched field by field.
#[derive(TS, Debug, PartialEq, Clone, Serialize, Deserialize)]
pub struct RuntimeContext {
    /// Store paths used throughout the app.
    pub paths: RuntimePaths,
    /// Active server connection details.
    pub active_server: ActiveServer,
    /// Effective Memos server settings for the running process.
    ///
    /// Includes startup resolution, such as a free port, and debug-only
    /// overrides. Edits to the current configuration do not affect these
    /// values until the application restarts or a hot restart rebinds
    /// a freshly resolved snapshot.
    pub memos: config::Memos,
}

/// Managed Memos server spawn failure surfaced to the loader.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
pub struct ServerSpawnFailure {
    /// Binary path that failed to start.
    pub path: String,
    /// Full error chain reported by the spawn attempt.
    pub error: String,
}

/// Result of a successful configuration update.
#[derive(TS, Debug, PartialEq, Clone, Serialize, Deserialize)]
pub struct ConfigUpdateResult {
    /// Whether the update only takes effect after restarting Memospot.
    pub restart_required: bool,
    /// Whether the update changed server-start fields between two
    /// local-intended configurations, so the running managed
    /// server should hot-restart instead of waiting for a full
    /// app restart.
    pub server_hot_restart_needed: bool,
}

/// Tauri-managed application state.
///
/// The single authoritative access path for the editable configuration and
/// the active runtime context. Commands receive it via `State`, event
/// handlers and owned background tasks access it through `AppHandle`.
#[derive(Clone)]
pub struct AppState {
    /// Shared runtime snapshot derived at startup.
    ///
    /// The same cell the bound managed server reads at start/stop
    /// entry, so a wholesale rebind here is what the next start
    /// acts on. Read through [`AppState::runtime_snapshot`];
    /// readers never hold the lock across an await.
    pub runtime: Arc<RwLock<RuntimeContext>>,
    /// Managed Memos server lifecycle, bound to the startup runtime.
    ///
    /// Start runs once from the startup task; both exit paths stop
    /// through this handle, which coalesces repeat stops.
    pub managed_memos_server: crate::managed_server::BoundManagedMemosServer,
    /// Synchronized editable configuration store.
    pub config: ConfigStore,
    /// Managed Memos server status: reported version and spawn failure.
    ///
    /// The spawn task records a failure, the readiness task records
    /// the version; the menu, event dispatch, and loader commands read
    /// through it. Clones held by the background tasks alias this one.
    pub server_status: ServerStatus,
    /// Current webview zoom factor, applied app-wide.
    ///
    /// Written by every zoom path; read back to step from the current level.
    pub zoom_level: Arc<RwLock<f64>>,
    /// Coalescing queue for runtime-owned window state.
    ///
    /// Merges through the configuration store's serialized path and drains
    /// before shutdown persistence.
    pub window_states: crate::window_state::WindowStateQueue,
    /// Linux paste-image gate state: per-webview nonces, epoch, and
    /// single-flight tracking (see `paste_image`).
    ///
    /// Plain synchronized collections only, so every platform carries the
    /// field while only Linux fills it.
    pub paste: crate::paste_image::PasteImageState,
    /// Single-flight lock for whole-server operations (hot
    /// restart and the server-updater session).
    ///
    /// Claimed with `try_lock_owned` so a concurrent operation is
    /// refused immediately instead of queueing behind a restart.
    pub server_operation_lock: Arc<tokio::sync::Mutex<()>>,
    /// Journal recovery-required block, set by startup journal
    /// classification and journal-retained critical failures,
    /// cleared by the recovery retry. While active, install,
    /// manual rollback, and hot restart are refused; only
    /// recovery proceeds.
    pub server_recovery_required: Arc<std::sync::atomic::AtomicBool>,
    /// Backend-owned server-updater session: the install,
    /// rollback, and recovery operations mutate it; the updater
    /// window reads snapshots and `server-updater-state` events.
    pub server_updater: crate::server_updater::session::ServerUpdaterSession,
    /// Backend-owned backup-manager session: create, restore,
    /// verify, and delete operations mutate it; the
    /// backup-manager window reads snapshots and
    /// `backup-manager-state` events.
    pub backup_manager: crate::backup_manager::session::BackupManagerSession,
    /// Set once shutdown begins. The updater waits observe it
    /// alongside the per-session cancel flag, and the readiness
    /// gate skips its blocking menu refresh while it is set.
    pub shutting_down: Arc<std::sync::atomic::AtomicBool>,
}

impl AppState {
    /// Assemble the shared application state from its startup parts.
    ///
    /// The window-state queue starts from the store's current maximized
    /// state; zoom, paste-image state, and server status start at their
    /// defaults.
    pub fn new(
        managed_memos_server: crate::managed_server::BoundManagedMemosServer,
        config: ConfigStore,
    ) -> Self {
        let maximized = config
            .snapshot()
            .current
            .memospot
            .window
            .maximized
            .unwrap_or_default();
        // The runtime cell comes from the bound server handle, so
        // app state and server can never hold different snapshots.
        let runtime = managed_memos_server.runtime_handle();
        Self {
            runtime,
            managed_memos_server,
            config: config.clone(),
            server_status: ServerStatus::default(),
            zoom_level: Arc::new(RwLock::new(1.0)),
            window_states: crate::window_state::WindowStateQueue::new(config, maximized),
            paste: crate::paste_image::PasteImageState::default(),
            server_operation_lock: Arc::new(tokio::sync::Mutex::new(())),
            server_recovery_required: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            server_updater: crate::server_updater::session::ServerUpdaterSession::default(),
            backup_manager: crate::backup_manager::session::BackupManagerSession::default(),
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Whether app shutdown has begun.
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Mark shutdown begun and signal any active updater or
    /// backup-manager session to cancel at its next boundary
    /// (waking download and confirmation waits).
    pub fn signal_sessions_shutdown(&self) {
        self.shutting_down
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.server_updater.signal_cancel();
        self.backup_manager.signal_cancel();
    }

    /// Whether a journal recovery-required block currently refuses
    /// whole-server operations.
    pub fn is_server_recovery_required(&self) -> bool {
        self.server_recovery_required
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Set or clear the journal recovery-required block.
    ///
    /// Startup classification and journal-retained critical
    /// failures set it; the recovery retry clears it.
    pub fn set_server_recovery_required(&self, required: bool) {
        self.server_recovery_required
            .store(required, std::sync::atomic::Ordering::SeqCst);
    }

    /// Clone the current runtime snapshot.
    ///
    /// The lock is held only for the clone; callers work on their
    /// own snapshot afterwards.
    pub fn runtime_snapshot(&self) -> RuntimeContext {
        self.runtime.read().expect("runtime lock poisoned").clone()
    }

    /// Replace the entire runtime snapshot with a freshly resolved
    /// one.
    ///
    /// Wholesale by construction: the bound server shares this
    /// cell, so its next start acts on exactly this snapshot and
    /// no selected-field patching can leave a mixed runtime.
    pub fn rebind_runtime(&self, runtime: RuntimeContext) {
        *self.runtime.write().expect("runtime lock poisoned") = runtime;
    }

    /// Signal updater and backup-manager cancellation, take
    /// the whole-server operation lock, drain queued window
    /// state, persist the configuration, then stop the managed
    /// server, in that order.
    ///
    /// A persistence failure is returned after the server stop, so the
    /// failure never skips the stop. Callers own reporting: the exit
    /// path dialogs, the updater path logs. Debug-only server overrides
    /// live in the runtime context, never in the current configuration,
    /// so the baseline comparison needs no restore step. Safe to run
    /// more than once: the flush drains once, persistence rewrites
    /// identical content, and the server stop coalesces onto its single
    /// execution (unless a previous stop was interrupted, which a
    /// later stop re-runs).
    pub async fn shutdown(&self) -> Result<(), store::ConfigError> {
        // Signal any active updater or backup-manager session
        // first (waking download and confirmation waits), then take the
        // whole-server operation lock: commit-phase operations
        // finish their health-check/rollback under it before
        // persistence and stop run.
        self.signal_sessions_shutdown();
        // Bounded wait: an operation wedged on a main-thread
        // dispatch must not freeze shutdown forever. On timeout
        // the stop below still coalesces onto its single
        // execution, and any live operation keeps its journal.
        let _operation_guard = match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            self.server_operation_lock.lock(),
        )
        .await
        {
            Ok(guard) => Some(guard),
            Err(_) => {
                log::error!(
                    "timed out waiting for the server operation lock during shutdown; \
                     proceeding without it"
                );
                None
            }
        };
        self.window_states.flush().await;
        let result = self.config.finalize_persistence().await;
        // The shutdown path discards the typed stop outcome exactly
        // as it discarded the old unit return.
        let _ = self.managed_memos_server.stop().await;
        result
    }
}

/// Apply debug-only Memos server mode and port overrides.
///
/// The overrides only affect the running process: they never enter the
/// current configuration, so shutdown compares the current configuration
/// against the startup baseline without restoring fields.
#[cfg(any(debug_assertions, test))]
pub fn apply_debug_overrides(memos: &mut config::Memos) {
    // ! `MEMOS_MODE` is retired from v0.26.0. Database is always in `prod` mode unless `MEMOS_DEMO=true` is set.
    // Use Memos in demo mode during development,
    // as it's already seeded with some data.
    memos.mode = Some("demo".to_string());
    memos.demo = Some(true);
    // Use an upper port to use a dedicated WebView cache for development.
    let dev_port = memos.port.unwrap_or_default().saturating_add(1);
    memos.port = Some(dev_port.clamp(1, 65535));
}

// Used only by ts-rs to discover exported bindings; never constructed at runtime.
#[allow(dead_code, clippy::large_enum_variant)]
#[derive(TS, Debug, PartialEq, Clone, Serialize, Deserialize)]
#[ts(export)]
enum ExportTSBindings {
    Config(Config),
    ConfigUpdateResult(ConfigUpdateResult),
    ServerSpawnFailure(ServerSpawnFailure),
    ServerTarget(ServerTarget),
    RemoteUrlErrorKind(RemoteUrlErrorKind),
    RemoteUrlResult(RemoteUrlResult),
    RestartMemosServerResult(crate::server_restart::RestartMemosServerResult),
    ServerUpdaterState(crate::server_updater::commands::ServerUpdaterState),
    ReleaseListPage(crate::server_updater::commands::ReleaseListPage),
    ResolveAssetResult(crate::server_updater::commands::ResolveAssetResult),
    SessionState(crate::server_updater::session::SessionState),
    BackupManagerState(crate::backup_manager::dto::BackupManagerState),
    BackupEntry(crate::backup_manager::dto::BackupEntry),
    BackupManagerSessionState(crate::backup_manager::session::BackupManagerSessionState),
}
