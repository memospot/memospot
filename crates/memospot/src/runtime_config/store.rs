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
        let locale_changed = current.memospot.window.locale != candidate.memospot.window.locale;

        candidate
            .save_to_file(&self.config_file)
            .await
            .map_err(|e| ConfigError::Persistence(e.to_string()))?;

        *self.current.write().expect("config lock poisoned") = Arc::new(candidate);
        Ok(ConfigUpdate {
            result: ConfigUpdateResult { restart_required },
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

fn remote_config_error(error: crate::remote::RemoteUrlError) -> ConfigError {
    ConfigError::InvalidConfig(format!(
        "invalid remote server URL: {}",
        error.kind.as_code()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_config::test_support::{default_store, patch, store_with};
    use serde_json::json;
    use tempfile::TempDir;

    fn remote_store(dir: &TempDir, enabled: bool, url: &str) -> ConfigStore {
        let mut config = Config::default();
        config.memospot.remote.enabled = Some(enabled);
        config.memospot.remote.url = Some(url.to_string());
        store_with(dir, config.clone(), config)
    }

    #[tokio::test]
    async fn invalid_remote_transition_is_rejected_atomically() {
        // GIVEN a store with a valid remote URL
        let dir = TempDir::new().expect("tempdir");
        let store = remote_store(&dir, true, "https://example.com/");
        let config_file = dir.path().join("memospot.yaml");
        let before = store.snapshot().current.clone();

        // WHEN the URL changes to an invalid value THEN it is rejected
        let error = store
            .apply_patch_and_persist(&patch("/memospot/remote/url", json!("not-a-url")))
            .await
            .expect_err("invalid remote URL should be rejected");

        // THEN memory and disk are untouched
        assert!(matches!(error, ConfigError::InvalidConfig(_)));
        assert_eq!(store.snapshot().current, before);
        assert!(!config_file.exists());
    }

    #[tokio::test]
    async fn valid_remote_transition_is_accepted() {
        // GIVEN a store with remote enabled
        let dir = TempDir::new().expect("tempdir");
        let store = remote_store(&dir, true, "https://example.com/");

        // WHEN the URL changes to another valid value THEN it persists
        store
            .apply_patch_and_persist(&patch(
                "/memospot/remote/url",
                json!("https://example.com/memos"),
            ))
            .await
            .expect("valid remote URL should be accepted");

        // THEN the new URL is persisted
        assert_eq!(
            store.snapshot().current.memospot.remote.url.as_deref(),
            Some("https://example.com/memos")
        );
    }

    #[tokio::test]
    async fn disabling_remote_with_invalid_url_is_recoverable() {
        // GIVEN an invalid stored remote URL with remote enabled
        let dir = TempDir::new().expect("tempdir");
        let store = remote_store(&dir, true, "not-a-url");

        // WHEN remote is disabled THEN the update is accepted
        store
            .apply_patch_and_persist(&patch("/memospot/remote/enabled", json!(false)))
            .await
            .expect("disabling remote should recover");

        // THEN remote mode is disabled
        assert_eq!(
            store.snapshot().current.memospot.remote.enabled,
            Some(false)
        );
    }

    #[tokio::test]
    async fn unrelated_save_with_invalid_remote_url_is_accepted() {
        // GIVEN an invalid stored remote URL with remote enabled
        let dir = TempDir::new().expect("tempdir");
        let store = remote_store(&dir, true, "not-a-url");

        // WHEN an unrelated setting changes THEN it persists
        store
            .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
            .await
            .expect("unrelated save should not be blocked");

        // THEN the theme is persisted and the invalid URL is unchanged
        assert_eq!(
            store.snapshot().current.memospot.window.theme.as_deref(),
            Some("dark")
        );
        assert_eq!(
            store.snapshot().current.memospot.remote.url.as_deref(),
            Some("not-a-url")
        );
    }

    #[tokio::test]
    async fn user_agent_edit_with_unchanged_invalid_url_is_accepted() {
        // GIVEN an invalid stored remote URL with remote enabled
        let dir = TempDir::new().expect("tempdir");
        let store = remote_store(&dir, true, "not-a-url");

        // WHEN only the user agent changes THEN it persists
        store
            .apply_patch_and_persist(&patch(
                "/memospot/remote/user_agent",
                json!("custom-agent"),
            ))
            .await
            .expect("user-agent-only edit should not validate the URL");

        // THEN the user agent is persisted
        assert_eq!(
            store
                .snapshot()
                .current
                .memospot
                .remote
                .user_agent
                .as_deref(),
            Some("custom-agent")
        );
    }

    #[tokio::test]
    async fn runtime_owned_update_cannot_change_remote_settings() {
        // GIVEN a store with default remote settings
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        // WHEN a runtime-owned update tries to change the remote URL
        store
            .update_runtime_owned_fields(|config| {
                config.memospot.remote.url = Some("not-a-url".into());
            })
            .await;

        // THEN the update is discarded
        assert_eq!(store.snapshot().current.memospot.remote.url, None);
    }

    #[test]
    fn fresh_state_starts_with_supplied_configuration_only() {
        let dir = TempDir::new().expect("tempdir");
        let mut current = Config::default();
        current.memospot.window.theme = Some("dark".to_string());
        let store = store_with(&dir, current.clone(), current.clone());

        let snapshot = store.snapshot();
        assert_eq!((*snapshot.current).clone(), current);
        assert_eq!((*snapshot.initial).clone(), current);

        // A fresh instance is not affected by previous tests.
        let other = default_store(&dir);
        assert_eq!(other.snapshot().current.memospot.window.theme, None);
    }

    #[tokio::test]
    async fn baseline_comparison_decides_shutdown_persistence() {
        let dir = TempDir::new().expect("tempdir");
        let config_file = dir.path().join("memospot.yaml");

        // Unchanged current configuration is not persisted.
        let config = Config::default();
        let store = ConfigStore::new(config.clone(), config, config_file.clone());
        store.finalize_persistence().await.expect("finalize");
        assert!(!config_file.exists());

        // Changed current configuration is persisted.
        let mut current = Config::default();
        current.memospot.window.theme = Some("dark".to_string());
        let initial = Config::default();
        let store = ConfigStore::new(current, initial, config_file.clone());
        store.finalize_persistence().await.expect("finalize");
        assert!(config_file.exists());
    }

    #[tokio::test]
    async fn valid_patch_commits_the_complete_candidate() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        let mut patch = patch("/memospot/window/theme", json!("dark"));
        patch.0.push(
            serde_json::from_value(
                json!({ "op": "replace", "path": "/memos/port", "value": 9999 }),
            )
            .expect("patch op"),
        );

        let result = store
            .apply_patch_and_persist(&patch)
            .await
            .expect("patch should succeed");

        assert!(result.result.restart_required);
        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.current.memospot.window.theme.as_deref(),
            Some("dark")
        );
        assert_eq!(snapshot.current.memos.port, Some(9999));

        // The full candidate is on disk and round-trips without schema changes.
        let on_disk: Config = serde_saphyr::from_str(
            &std::fs::read_to_string(dir.path().join("memospot.yaml")).expect("config file"),
        )
        .expect("on-disk config should parse");
        assert_eq!(on_disk, *snapshot.current);
    }

    #[tokio::test]
    async fn invalid_patch_leaves_memory_and_disk_unchanged() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);
        let config_file = dir.path().join("memospot.yaml");

        // Unparseable patch operations are rejected before touching state.
        let broken: Result<Patch, _> = serde_json::from_value(json!([{
            "op": "bogus",
            "path": "/memospot/window/theme",
            "value": "dark"
        }]));
        assert!(broken.is_err());

        // Valid patch ops pointing at a nonexistent path.
        let missing_path = patch("/does/not/exist", json!("x"));
        store
            .apply_patch_and_persist(&missing_path)
            .await
            .expect_err("patch should fail");

        // A patch that produces an invalid Config.
        let wrong_type = patch("/memos/port", json!("not-a-port"));
        let error = store
            .apply_patch_and_persist(&wrong_type)
            .await
            .expect_err("patch should fail");
        assert!(matches!(error, ConfigError::InvalidConfig(_)));

        // Memory and disk are untouched by all rejected patches.
        assert_eq!(store.snapshot().current.memospot.window.theme, None);
        assert!(!config_file.exists());
    }

    #[tokio::test]
    async fn persistence_failure_returns_error_without_false_success() {
        let dir = TempDir::new().expect("tempdir");
        // A directory cannot be written as a configuration file.
        let store = ConfigStore::new(
            Config::default(),
            Config::default(),
            dir.path().to_path_buf(),
        );
        let before = store.snapshot().current.clone();

        let error = store
            .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
            .await
            .expect_err("persistence should fail");

        assert!(matches!(error, ConfigError::Persistence(_)));
        assert_eq!(store.snapshot().current, before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_updates_to_different_fields_are_all_retained() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        let patches = [
            ("/memospot/window/theme", json!("dark")),
            ("/memospot/window/reduce_animation", json!(true)),
            ("/memospot/window/locale", json!("es")),
            ("/memospot/window/hide_menu_bar", json!(true)),
            ("/memospot/window/maximized", json!(true)),
            ("/memos/port", json!(9999)),
            ("/memospot/remote/enabled", json!(true)),
            ("/memospot/updater/enabled", json!(false)),
            ("/memospot/log/enabled", json!(true)),
            ("/memospot/migrations/enabled", json!(false)),
            ("/memospot/backups/enabled", json!(false)),
            ("/memospot/env/enabled", json!(true)),
        ];

        let mut handles = Vec::new();
        for (path, value) in patches {
            let store = store.clone();
            handles.push(tokio::spawn(async move {
                store
                    .apply_patch_and_persist(&patch(path, value))
                    .await
                    .expect("patch should succeed");
            }));
        }
        for handle in handles {
            handle.await.expect("task should finish");
        }

        // No update was lost to a stale clone.
        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.current.memospot.window.theme.as_deref(),
            Some("dark")
        );
        assert_eq!(
            snapshot.current.memospot.window.reduce_animation,
            Some(true)
        );
        assert_eq!(
            snapshot.current.memospot.window.locale.as_deref(),
            Some("es")
        );
        assert_eq!(snapshot.current.memospot.window.hide_menu_bar, Some(true));
        assert_eq!(snapshot.current.memospot.window.maximized, Some(true));
        assert_eq!(snapshot.current.memos.port, Some(9999));
        assert_eq!(snapshot.current.memospot.remote.enabled, Some(true));
        assert_eq!(snapshot.current.memospot.updater.enabled, Some(false));
        assert_eq!(snapshot.current.memospot.log.enabled, Some(true));
        assert_eq!(snapshot.current.memospot.migrations.enabled, Some(false));
        assert_eq!(snapshot.current.memospot.backups.enabled, Some(false));
        assert_eq!(snapshot.current.memospot.env.enabled, Some(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn runtime_owned_update_merges_with_concurrent_settings_patch() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        let store_settings = store.clone();
        let settings = tokio::spawn(async move {
            store_settings
                .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
                .await
                .expect("patch should succeed");
        });

        let store_window = store.clone();
        let window = tokio::spawn(async move {
            store_window
                .update_runtime_owned_fields(|config| {
                    config.memospot.window.x = Some(42);
                    config.memospot.window.y = Some(24);
                })
                .await;
        });

        settings.await.expect("settings task");
        window.await.expect("window task");

        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.current.memospot.window.theme.as_deref(),
            Some("dark")
        );
        assert_eq!(snapshot.current.memospot.window.x, Some(42));
        assert_eq!(snapshot.current.memospot.window.y, Some(24));
    }

    #[tokio::test]
    async fn restart_requirement_is_measured_against_startup_baseline() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        let changed = patch("/memos/port", json!(9999));
        assert!(
            store
                .apply_patch_and_persist(&changed)
                .await
                .expect("patch should succeed")
                .result
                .restart_required
        );

        let reverted = patch("/memos/port", json!(5230));
        assert!(
            !store
                .apply_patch_and_persist(&reverted)
                .await
                .expect("patch should succeed")
                .result
                .restart_required
        );
    }

    #[tokio::test]
    async fn runtime_owned_window_updates_do_not_create_restart_requirement() {
        let dir = TempDir::new().expect("tempdir");
        let store = default_store(&dir);

        store
            .update_runtime_owned_fields(|config| {
                config.memospot.window.x = Some(42);
                config.memospot.window.y = Some(24);
            })
            .await;

        let result = store
            .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
            .await
            .expect("patch should succeed");

        assert!(!result.result.restart_required);
    }

    /// One configuration change expressible through both commit entries.
    #[derive(Clone, Copy)]
    enum EntryScenario {
        Theme,
        Restart,
        Locale,
        InvalidRemote,
        PersistenceFailure,
    }

    impl EntryScenario {
        const ALL: [Self; 5] = [
            Self::Theme,
            Self::Restart,
            Self::Locale,
            Self::InvalidRemote,
            Self::PersistenceFailure,
        ];

        fn name(self) -> &'static str {
            match self {
                Self::Theme => "theme",
                Self::Restart => "restart-required",
                Self::Locale => "locale",
                Self::InvalidRemote => "invalid remote",
                Self::PersistenceFailure => "persistence failure",
            }
        }

        /// The file (or path) this scenario's store persists to.
        fn config_file(self, dir: &TempDir) -> PathBuf {
            match self {
                Self::PersistenceFailure => dir.path().to_path_buf(),
                _ => dir.path().join("memospot.yaml"),
            }
        }

        fn store(self, dir: &TempDir) -> ConfigStore {
            match self {
                Self::InvalidRemote => remote_store(dir, true, "https://example.com/"),
                Self::PersistenceFailure => ConfigStore::new(
                    Config::default(),
                    Config::default(),
                    self.config_file(dir),
                ),
                _ => default_store(dir),
            }
        }

        fn patch(self) -> Patch {
            match self {
                Self::Theme | Self::PersistenceFailure => {
                    patch("/memospot/window/theme", json!("dark"))
                }
                Self::Restart => patch("/memos/port", json!(9999)),
                Self::Locale => patch("/memospot/window/locale", json!("es")),
                Self::InvalidRemote => patch("/memospot/remote/url", json!("not-a-url")),
            }
        }

        fn apply(self, config: &mut Config) {
            match self {
                Self::Theme | Self::PersistenceFailure => {
                    config.memospot.window.theme = Some("dark".into());
                }
                Self::Restart => config.memos.port = Some(9999),
                Self::Locale => config.memospot.window.locale = Some("es".into()),
                Self::InvalidRemote => config.memospot.remote.url = Some("not-a-url".into()),
            }
        }

        /// Expected outcome, stated independently of either commit entry.
        fn expected(self) -> Expected {
            match self {
                Self::Theme => Expected::Committed {
                    restart_required: false,
                    locale_changed: false,
                },
                Self::Restart => Expected::Committed {
                    restart_required: true,
                    locale_changed: false,
                },
                Self::Locale => Expected::Committed {
                    restart_required: false,
                    locale_changed: true,
                },
                Self::InvalidRemote => Expected::Rejected(ErrorKind::InvalidConfig),
                Self::PersistenceFailure => Expected::Rejected(ErrorKind::Persistence),
            }
        }
    }

    /// Externally visible class of a rejected commit.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum ErrorKind {
        InvalidPatch,
        InvalidConfig,
        Persistence,
    }

    impl ErrorKind {
        fn of(error: &ConfigError) -> Self {
            match error {
                ConfigError::InvalidPatch(_) => Self::InvalidPatch,
                ConfigError::InvalidConfig(_) => Self::InvalidConfig,
                ConfigError::Persistence(_) => Self::Persistence,
            }
        }
    }

    /// Expected outcome of one scenario, independent of the commit entry.
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Expected {
        Committed {
            restart_required: bool,
            locale_changed: bool,
        },
        Rejected(ErrorKind),
    }

    fn assert_entry_outcome(
        expected: Expected,
        outcome: &Result<ConfigUpdate, ConfigError>,
        scenario: &str,
        entry: &str,
    ) {
        match (expected, outcome) {
            (
                Expected::Committed {
                    restart_required,
                    locale_changed,
                },
                Ok(update),
            ) => assert_eq!(
                (update.result.restart_required, update.locale_changed),
                (restart_required, locale_changed),
                "{scenario} ({entry}): classification"
            ),
            (Expected::Committed { .. }, Err(error)) => {
                panic!("{scenario} ({entry}): expected a commit, got {error:?}")
            }
            (Expected::Rejected(kind), Err(error)) => {
                assert_eq!(
                    ErrorKind::of(error),
                    kind,
                    "{scenario} ({entry}): error kind"
                );
            }
            (Expected::Rejected(kind), Ok(update)) => {
                panic!("{scenario} ({entry}): expected {kind:?}, got {update:?}")
            }
        }
    }

    #[tokio::test]
    async fn both_entries_share_one_commit_policy() {
        for scenario in EntryScenario::ALL {
            // GIVEN two stores in the same state, one per commit entry
            let patch_dir = TempDir::new().expect("tempdir");
            let typed_dir = TempDir::new().expect("tempdir");
            let patched = scenario.store(&patch_dir);
            let typed = scenario.store(&typed_dir);
            let before = patched.snapshot();

            // WHEN the same change goes through each entry
            let patch_outcome = patched.apply_patch_and_persist(&scenario.patch()).await;
            let typed_outcome = typed
                .update_and_persist(|config| scenario.apply(config))
                .await;

            // THEN each entry matches the independently stated expectation
            assert_entry_outcome(
                scenario.expected(),
                &patch_outcome,
                scenario.name(),
                "patch",
            );
            assert_entry_outcome(
                scenario.expected(),
                &typed_outcome,
                scenario.name(),
                "typed",
            );

            // AND the entries agree with each other
            match (&patch_outcome, &typed_outcome) {
                (Ok(patch_update), Ok(typed_update)) => {
                    assert_eq!(patch_update, typed_update, "{}: update", scenario.name());
                }
                (Err(patch_error), Err(typed_error)) => {
                    assert_eq!(
                        ErrorKind::of(patch_error),
                        ErrorKind::of(typed_error),
                        "{}: error",
                        scenario.name()
                    );
                }
                _ => panic!(
                    "{}: entries diverged: patch={patch_outcome:?}, typed={typed_outcome:?}",
                    scenario.name()
                ),
            }

            // AND memory holds the expected publish state
            assert_eq!(
                patched.snapshot(),
                typed.snapshot(),
                "{}: memory",
                scenario.name()
            );
            match scenario.expected() {
                Expected::Committed { .. } => {
                    assert_ne!(patched.snapshot(), before, "{}: publish", scenario.name());
                }
                Expected::Rejected(_) => {
                    assert_eq!(
                        patched.snapshot(),
                        before,
                        "{}: no publish",
                        scenario.name()
                    );
                }
            }

            // AND the configured file holds the expected disk state
            let patch_file = scenario.config_file(&patch_dir);
            let typed_file = scenario.config_file(&typed_dir);
            match scenario.expected() {
                Expected::Committed { .. } => {
                    let patch_disk = std::fs::read_to_string(&patch_file)
                        .expect("patch entry should persist");
                    let typed_disk = std::fs::read_to_string(&typed_file)
                        .expect("typed entry should persist");
                    let patch_saved: Config = serde_saphyr::from_str(&patch_disk)
                        .expect("patch disk config should parse");
                    let typed_saved: Config = serde_saphyr::from_str(&typed_disk)
                        .expect("typed disk config should parse");
                    assert_eq!(
                        patch_saved,
                        *patched.snapshot().current,
                        "{}: patch disk",
                        scenario.name()
                    );
                    assert_eq!(
                        typed_saved,
                        *typed.snapshot().current,
                        "{}: typed disk",
                        scenario.name()
                    );
                }
                Expected::Rejected(_) => {
                    // A directory target is rejected before any write, so only
                    // the non-directory rejection has observable disk state.
                    if matches!(scenario, EntryScenario::InvalidRemote) {
                        for (entry, dir) in [("patch", &patch_dir), ("typed", &typed_dir)] {
                            assert!(
                                std::fs::read_dir(dir.path())
                                    .expect("tempdir")
                                    .next()
                                    .is_none(),
                                "{}: {entry} entry left artifacts",
                                scenario.name()
                            );
                        }
                    }
                }
            }
        }
    }
}
