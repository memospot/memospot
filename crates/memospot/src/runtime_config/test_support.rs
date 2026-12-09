//! Shared fixtures for configuration-store tests.

use super::ConfigStore;
use config::Config;
use json_patch::Patch;
use serde_json::json;
use tempfile::TempDir;

pub(crate) fn store_with(dir: &TempDir, current: Config, initial: Config) -> ConfigStore {
    ConfigStore::new(current, initial, dir.path().join("memospot.yaml"))
}

pub(crate) fn default_store(dir: &TempDir) -> ConfigStore {
    let config = Config::default();
    store_with(dir, config.clone(), config)
}

pub(crate) fn patch(path: &str, value: serde_json::Value) -> Patch {
    serde_json::from_value(json!([{ "op": "replace", "path": path, "value": value }]))
        .expect("test patch should be valid")
}
