//! Synchronized configuration store.
//!
//! Owns the current configuration and its startup baseline. Every mutation
//! passes through one serialized read-modify-write path so settings updates,
//! locale changes, and window-state updates cannot overwrite one another.

use super::ConfigUpdateResult;
use crate::remote::validate_remote_transition;
use config::Config;
use json_patch::Patch;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// A consistent, immutable view of the configuration store.
#[derive(Debug, PartialEq, Clone)]
pub struct ConfigSnapshot {
    /// The current configuration.
    pub current: Arc<Config>,
    /// The configuration as loaded at startup.
    ///
    /// Named baseline used to decide whether the current configuration
    /// changed and needs to be persisted. Do not modify.
    pub initial: Arc<Config>,
}

/// Internal result of a configuration update.
#[derive(Debug, PartialEq, Clone)]
pub struct ConfigUpdate {
    /// Result exposed to the frontend.
    pub result: ConfigUpdateResult,
    /// Whether the update changed the persisted locale preference.
    pub locale_changed: bool,
}

/// Errors that can occur while updating the managed configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The JSON Patch could not be parsed or applied.
    #[error("invalid configuration patch: {0}")]
    InvalidPatch(String),
    /// The patched configuration is not a valid `Config`.
    #[error("patch produced an invalid configuration: {0}")]
    InvalidConfig(String),
    /// The configuration could not be persisted to disk.
    #[error("failed to persist configuration: {0}")]
    Persistence(String),
}

/// Apply a JSON Patch to a configuration, producing a candidate.
pub fn apply_patch(config: &Config, patch: &Patch) -> Result<Config, ConfigError> {
    let mut value =
        serde_json::to_value(config).map_err(|e| ConfigError::InvalidConfig(e.to_string()))?;
    json_patch::patch(&mut value, patch)
        .map_err(|e| ConfigError::InvalidPatch(e.to_string()))?;
    serde_json::from_value(value).map_err(|e| ConfigError::InvalidConfig(e.to_string()))
}

/// Normalize a configuration candidate before it is committed.
///
/// Applies the existing demo-mode compatibility rules so persisted values
/// always match the normalized form used at startup.
pub fn normalize_config(mut config: Config) -> Config {
    config.memos.normalize();
    config
}

/// Synchronized configuration store.
#[derive(Clone)]
pub struct ConfigStore {
    current: Arc<RwLock<Arc<Config>>>,
    initial: Arc<Config>,
    restart_baseline: Arc<RwLock<Arc<Config>>>,
    writer: Arc<tokio::sync::Mutex<()>>,
    config_file: PathBuf,
}

impl ConfigStore {
    /// Create a store for the given current configuration and startup baseline.
    pub fn new(current: Config, initial: Config, config_file: PathBuf) -> Self {
        Self {
            restart_baseline: Arc::new(RwLock::new(Arc::new(current.clone()))),
            current: Arc::new(RwLock::new(Arc::new(current))),
            initial: Arc::new(initial),
            writer: Arc::new(tokio::sync::Mutex::new(())),
            config_file,
        }
    }

    /// Consistent read of the store: the current configuration and
    /// the startup baseline.
    pub fn snapshot(&self) -> ConfigSnapshot {
        ConfigSnapshot {
            current: self.current.read().expect("config lock poisoned").clone(),
            initial: self.initial.clone(),
        }
    }

    /// Validate, persist, and commit a user configuration patch.
    ///
    /// The patch is applied to a candidate, normalized, and classified for
    /// restart impact. Only after persistence succeeds is the candidate
    /// published as the synchronized current configuration, so a failed write
    /// is never reported as a successful update.
    pub async fn apply_patch_and_persist(
        &self,
        patch: &Patch,
    ) -> Result<ConfigUpdate, ConfigError> {
        self.commit(|current| apply_patch(current, patch)).await
    }

    /// Apply a typed, fully type-checked mutation to the configuration.
    ///
    /// Unlike `apply_patch_and_persist`, the field being changed is known at
    /// compile time — no stringly-typed JSON Pointer, no `serde_json::to_value`
    /// / `from_value` round-trip. The closure receives `&mut Config` directly.
    pub async fn update_and_persist<F>(&self, update: F) -> Result<ConfigUpdate, ConfigError>
    where
        F: FnOnce(&mut Config) + Send,
    {
        self.commit(|current| {
            let mut candidate = (*current).clone();
            update(&mut candidate);
            Ok(candidate)
        })
        .await
    }

    /// Serialized commit of one candidate: normalize, validate, classify,
    /// persist, then publish.
    ///
    /// `build` derives the candidate from the current configuration while the
    /// writer lock is held, so no update can interleave between read and write.
    /// Persistence happens before publication, so a failed write is never
    /// reported as a successful update.
    async fn commit(
        &self,
        build: impl FnOnce(&Config) -> Result<Config, ConfigError> + Send,
    ) -> Result<ConfigUpdate, ConfigError> {
        let _writer = self.writer.lock().await;

        let current = self.snapshot().current;
        let candidate = normalize_config(build(&current)?);
        validate_remote_transition(&current, &candidate).map_err(remote_config_error)?;
        let restart_baseline = self
            .restart_baseline
            .read()
            .expect("config lock poisoned")
            .clone();
        let restart_required = restart_baseline.restart_required(&candidate);
        let server_hot_restart_needed = Config::server_hot_restart_needed(
            &current,
            &candidate,
            is_local_intended(&current),
            is_local_intended(&candidate),
        );
        let locale_changed = current.memospot.window.locale != candidate.memospot.window.locale;

        candidate
            .save_to_file(&self.config_file)
            .await
            .map_err(|e| ConfigError::Persistence(e.to_string()))?;

        *self.current.write().expect("config lock poisoned") = Arc::new(candidate);
        Ok(ConfigUpdate {
            result: ConfigUpdateResult {
                restart_required,
                server_hot_restart_needed,
            },
            locale_changed,
        })
    }

    /// Merge runtime-owned fields into the current configuration.
    ///
    /// Used for in-session fields such as window state. The update is not
    /// persisted immediately; it is written to disk at shutdown by
    /// [`finalize_persistence`](Self::finalize_persistence), which keeps the
    /// deferred dirty state explicit. Remote settings are not runtime-owned;
    /// a closure that changes them is discarded.
    pub async fn update_runtime_owned_fields(&self, update: impl Fn(&mut Config) + Send) {
        let _writer = self.writer.lock().await;

        let mut current = (**self.current.read().expect("config lock poisoned")).clone();
        let mut restart_baseline =
            (**self.restart_baseline.read().expect("config lock poisoned")).clone();
        let current_remote = current.memospot.remote.clone();
        let baseline_remote = restart_baseline.memospot.remote.clone();

        update(&mut current);
        update(&mut restart_baseline);

        if current.memospot.remote != current_remote
            || restart_baseline.memospot.remote != baseline_remote
        {
            log::error!(
                "refusing runtime-owned configuration update that changes remote server settings"
            );
            return;
        }

        *self.current.write().expect("config lock poisoned") = Arc::new(current);
        *self.restart_baseline.write().expect("config lock poisoned") =
            Arc::new(restart_baseline);
    }

    /// Replace the current port only when it still equals
    /// `expected`, in memory only.
    ///
    /// The hot-restart port persist: the probed port becomes true
    /// for the running server, but the restart baseline must not
    /// move until the apply succeeds (absorption does that), and a
    /// save that landed during the operation must not be
    /// overwritten. The compare-and-swap on the current value is
    /// what keeps a concurrent save's divergence intact. Nothing
    /// is written to disk here; the file follows at the existing
    /// finalize/next-save writes.
    pub async fn replace_current_port_if_unchanged(
        &self,
        expected: Option<u16>,
        replacement: u16,
    ) {
        let _writer = self.writer.lock().await;
        let mut current = (**self.current.read().expect("config lock poisoned")).clone();
        if current.memos.port != expected {
            return;
        }
        current.memos.port = Some(replacement);
        *self.current.write().expect("config lock poisoned") = Arc::new(current);
    }

    /// The restart baseline: the comparison values restart impact
    /// is measured against.
    pub fn restart_baseline_snapshot(&self) -> Arc<Config> {
        self.restart_baseline
            .read()
            .expect("config lock poisoned")
            .clone()
    }

    /// Whether the current configuration diverges from the restart
    /// baseline in a startup-only setting, right now.
    pub fn restart_required_now(&self) -> bool {
        self.restart_baseline_snapshot()
            .restart_required(&self.snapshot().current)
    }

    /// Absorb a successfully hot-applied snapshot into the restart
    /// baseline, inside the writer lock.
    ///
    /// Only the hot-tier (`memos.*`) fields of the snapshot merge
    /// into the existing baseline — never wholesale replacement,
    /// never resolved runtime values. Later saves keep whatever
    /// divergence they introduced. Nothing is written to disk:
    /// the baseline is in-memory comparison state, and the file
    /// already holds the persisted candidate.
    pub async fn absorb_hot_restart_baseline(&self, snapshot: &Config) {
        let _writer = self.writer.lock().await;
        let mut baseline =
            (**self.restart_baseline.read().expect("config lock poisoned")).clone();
        baseline.absorb_hot_restart_fields(snapshot);
        *self.restart_baseline.write().expect("config lock poisoned") = Arc::new(baseline);
    }

    /// Persist the current configuration if it differs from the startup baseline.
    ///
    /// Called at shutdown after queued window-state updates have drained
    /// (see the shutdown path). The baseline comparison is explicit and
    /// never mutates the current configuration.
    pub async fn finalize_persistence(&self) -> Result<(), ConfigError> {
        let _writer = self.writer.lock().await;
        let snapshot = self.snapshot();
        if snapshot.current != snapshot.initial {
            snapshot
                .current
                .save_to_file(&self.config_file)
                .await
                .map_err(|e| ConfigError::Persistence(e.to_string()))?;
        }
        Ok(())
    }
}

/// Whether a configuration intends the local managed server.
///
/// Resolved against the configuration's own port: the managed
/// localhost equivalence is port-sensitive, and no probe has run
/// at save time. Debug builds first apply the debug port bump
/// (mirroring `apply_debug_overrides` and the frontend mirror), so
/// a URL pinned to the debug-effective port still classifies
/// local. An invalid-binary configuration still counts as
/// local-intended — its target resolves managed before the binary
/// conversion that marks it invalid.
pub(crate) fn is_local_intended(config: &Config) -> bool {
    let saved_port = config.memos.port.unwrap_or_default();
    #[cfg(any(debug_assertions, test))]
    let effective_port = saved_port.saturating_add(1).clamp(1, 65535);
    #[cfg(not(any(debug_assertions, test)))]
    let effective_port = saved_port;
    crate::remote::resolve_server_target(config, effective_port).is_local_intended()
}

fn remote_config_error(error: crate::remote::RemoteUrlError) -> ConfigError {
    ConfigError::InvalidConfig(format!(
        "invalid remote server URL: {}",
        error.kind.as_code()
    ))
}

#[cfg(test)]
mod tests;
