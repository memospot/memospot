//! Shared fixtures for configuration-store and application-state tests.

use super::{ActiveServer, AppState, ConfigStore, RuntimeContext, RuntimePaths};
use crate::managed_server::ManagedMemosServer;
use crate::remote::ServerTarget;
use config::{Config, Memos};
use json_patch::Patch;
use serde_json::json;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub(crate) fn store_with(dir: &TempDir, current: Config, initial: Config) -> ConfigStore {
    ConfigStore::new(current, initial, dir.path().join("memospot.yaml"))
}

pub(crate) fn default_store(dir: &TempDir) -> ConfigStore {
    let config = Config::default();
    store_with(dir, config.clone(), config)
}

/// Default [`AppState`] for harnesses that do not care about paths
/// beyond the Memospot data directory.
pub(crate) fn app_state(store: &ConfigStore, memospot_data: &Path) -> AppState {
    let runtime = RuntimeContext {
        paths: RuntimePaths {
            memos_bin: PathBuf::new(),
            memos_data: PathBuf::new(),
            memos_db_file: PathBuf::new(),
            memospot_config_file: PathBuf::new(),
            memospot_cwd: PathBuf::new(),
            memospot_data: memospot_data.to_path_buf(),
        },
        active_server: ActiveServer {
            target: ServerTarget::Managed {
                url: "http://localhost:5230/".into(),
            },
            user_agent: "test".into(),
        },
        memos: Memos::default(),
    };
    AppState::new(
        ManagedMemosServer::system(memospot_data.to_path_buf())
            .bind(std::sync::Arc::new(std::sync::RwLock::new(runtime))),
        store.clone(),
    )
}

pub(crate) fn patch(path: &str, value: serde_json::Value) -> Patch {
    serde_json::from_value(json!([{ "op": "replace", "path": path, "value": value }]))
        .expect("test patch should be valid")
}
