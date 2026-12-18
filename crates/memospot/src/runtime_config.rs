//! Application-wide configuration state.
//!
//! [`AppState`] is the single Tauri-managed source of truth for the editable
//! configuration and the immutable runtime context derived from it at startup.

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

/// Immutable, startup-derived view of the running process.
///
/// Created once during `run()` after the configuration file is loaded and all
/// derived values are calculated. It represents the active process, not every
/// subsequent edit to the current configuration.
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
    /// values until the application restarts.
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
}

/// Tauri-managed application state.
///
/// The single authoritative access path for the editable configuration and
/// the active runtime context. Commands receive it via `State`, event
/// handlers and owned background tasks access it through `AppHandle`.
#[derive(Clone)]
pub struct AppState {
    /// Immutable runtime context derived at startup.
    pub runtime: RuntimeContext,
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
}

impl AppState {
    /// Assemble the shared application state from its startup parts.
    ///
    /// The window-state queue starts from the store's current maximized
    /// state; zoom, paste-image state, and server status start at their
    /// defaults.
    pub fn new(
        runtime: RuntimeContext,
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
        Self {
            runtime,
            managed_memos_server,
            config: config.clone(),
            server_status: ServerStatus::default(),
            zoom_level: Arc::new(RwLock::new(1.0)),
            window_states: crate::window_state::WindowStateQueue::new(config, maximized),
            paste: crate::paste_image::PasteImageState::default(),
        }
    }

    /// Drain queued window state, persist the configuration, then stop
    /// the managed server, in that order.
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
        self.window_states.flush().await;
        let result = self.config.finalize_persistence().await;
        self.managed_memos_server.stop().await;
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
    let dev_port = memos.port.unwrap_or_default() + 1;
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
}
