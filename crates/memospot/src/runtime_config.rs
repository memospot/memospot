//! Application-wide configuration state.
//!
//! [`AppState`] is the single Tauri-managed source of truth for the editable
//! configuration and the immutable runtime context derived from it at startup.

pub(crate) mod store;

#[cfg(test)]
pub(crate) mod test_support;

pub use store::ConfigStore;

use crate::remote::{RemoteUrlErrorKind, RemoteUrlResult, ServerTarget};
use config::Config;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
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
    /// Memospot backup directory path.
    pub memospot_bin: PathBuf,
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
    /// Resolved server target. Invalid targets carry a redacted display value.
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
    /// Memos server version once the readiness probe delivers it.
    ///
    /// Written once by the single readiness task; read by the menu version
    /// entry and the changelog link. [`None`] until delivered.
    pub memos_version: Arc<RwLock<Option<String>>>,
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
    pub paste: PasteImageState,
}

impl AppState {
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
    /// execution.
    pub async fn shutdown(&self) -> Result<(), store::ConfigError> {
        self.window_states.flush().await;
        let result = self.config.finalize_persistence().await;
        self.managed_memos_server.stop().await;
        result
    }
}

/// Synchronized Linux paste-image gate state.
///
/// Holds the per-webview page-load token `(nonce, epoch)`, the monotonically
/// increasing injection epoch, and the set of webview labels with a clipboard
/// read in flight. All mutation passes through the interior mutexes, so
/// holders never see a partially updated entry.
#[derive(Clone, Default)]
pub struct PasteImageState {
    tokens: Arc<Mutex<HashMap<String, (String, u64)>>>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    inflight: Arc<Mutex<HashSet<String>>>,
}

/// Guard releasing one webview's single-flight claim on drop.
///
/// The claim always releases on completion, timeout, or error, so one stuck
/// read can never disable paste until reload.
pub struct PasteInflightGuard {
    state: Arc<Mutex<HashSet<String>>>,
    label: String,
}

impl Drop for PasteInflightGuard {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.state.lock() {
            inflight.remove(&self.label);
        }
    }
}

// The token API is live only on Linux (the paste feature is Linux-only),
// but the state itself stays cross-platform so `AppState` is uniform;
// allow the resulting never-used methods off Linux rather than
// cfg-splitting the struct and every construction site.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl PasteImageState {
    /// Mint the next injection epoch, starting at 1.
    pub fn next_epoch(&self) -> u64 {
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1)
    }

    /// Record the page-load token for a webview, replacing any previous one.
    pub fn store_token(&self, label: &str, nonce: String, epoch: u64) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.insert(label.to_string(), (nonce, epoch));
        }
    }

    /// Read the current page-load token for a webview, if any.
    pub fn token_for(&self, label: &str) -> Option<(String, u64)> {
        self.tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(label).cloned())
    }

    /// Forget a webview's token, e.g. after its window is destroyed.
    pub fn remove(&self, label: &str) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.remove(label);
        }
    }

    /// Claim the single-flight slot for a webview, or [`None`] when a read
    /// for that webview is already running.
    pub fn try_acquire(&self, label: &str) -> Option<PasteInflightGuard> {
        let mut inflight = self.inflight.lock().ok()?;
        if !inflight.insert(label.to_string()) {
            return None;
        }
        Some(PasteInflightGuard {
            state: Arc::clone(&self.inflight),
            label: label.to_string(),
        })
    }
}

/// Apply debug-only Memos server mode and port overrides.
///
/// The overrides only affect the running process: they never enter the
/// current configuration, so shutdown compares the current configuration
/// against the startup baseline without restoring fields.
#[cfg(debug_assertions)]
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
    ServerTarget(ServerTarget),
    RemoteUrlErrorKind(RemoteUrlErrorKind),
    RemoteUrlResult(RemoteUrlResult),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desired_configuration_and_runtime_context_are_separate() {
        // Kept as historical name for test output compatibility.
        let mut current = Config::default();
        current.memos.port = Some(5230);
        let mut runtime_memos = current.memos.clone();
        runtime_memos.port = Some(5231);

        let runtime = RuntimeContext {
            paths: RuntimePaths {
                memos_bin: PathBuf::new(),
                memos_data: PathBuf::new(),
                memos_db_file: PathBuf::new(),
                memospot_bin: PathBuf::new(),
                memospot_config_file: PathBuf::new(),
                memospot_cwd: PathBuf::new(),
                memospot_data: PathBuf::new(),
            },
            active_server: ActiveServer {
                target: ServerTarget::Managed {
                    url: "http://localhost:5231/".into(),
                },
                user_agent: "test".into(),
            },
            memos: runtime_memos,
        };

        // The active runtime keeps the startup port while the current
        // configuration stays untouched.
        assert_eq!(runtime.memos.port, Some(5231));
        assert_eq!(current.memos.port, Some(5230));
        assert_eq!(
            runtime.active_server.target.url(),
            Some("http://localhost:5231/")
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_overrides_apply_to_runtime_memos_only() {
        let mut memos = config::Memos::default();
        let original_port = memos.port;

        apply_debug_overrides(&mut memos);

        assert_eq!(memos.mode.as_deref(), Some("demo"));
        assert_eq!(memos.demo, Some(true));
        assert_eq!(memos.port, Some(original_port.unwrap() + 1));
    }

    #[test]
    fn paste_tokens_are_scoped_per_webview_label() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();
        let first = "a".repeat(32);
        let second = "b".repeat(32);

        // WHEN tokens are stored for two labels
        state.store_token("main", first.clone(), 1);
        state.store_token("settings", second.clone(), 2);

        // THEN each label reads its own token
        assert_eq!(state.token_for("main"), Some((first, 1)));
        assert_eq!(state.token_for("settings"), Some((second.clone(), 2)));

        // AND overwriting one label leaves the other alone
        let third = "c".repeat(32);
        state.store_token("main", third.clone(), 3);
        assert_eq!(state.token_for("main"), Some((third, 3)));
        assert_eq!(state.token_for("settings"), Some((second, 2)));

        // AND removing one label forgets only that token
        state.remove("main");
        assert_eq!(state.token_for("main"), None);
        assert!(state.token_for("settings").is_some());
    }

    #[test]
    fn paste_single_flight_releases_on_drop() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();

        // WHEN a claim is held for one label
        let guard = state.try_acquire("main").expect("first claim should hold");

        // THEN a second claim for the same label fails while another label succeeds
        assert!(state.try_acquire("main").is_none());
        let _other = state
            .try_acquire("settings")
            .expect("other labels are independent");

        // AND dropping the guard frees the slot
        drop(guard);
        assert!(state.try_acquire("main").is_some());
    }

    #[test]
    fn paste_epoch_increases_monotonically() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();

        // WHEN epochs are minted THEN each exceeds the last, starting at 1
        let first = state.next_epoch();
        let second = state.next_epoch();
        assert_eq!(first, 1);
        assert!(second > first);
    }
}
