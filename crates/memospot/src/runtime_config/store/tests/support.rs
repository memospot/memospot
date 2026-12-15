//! Fixtures shared by the configuration-store suites.

use super::super::*;
use crate::runtime_config::test_support::store_with;
use tempfile::TempDir;

pub(super) fn remote_store(dir: &TempDir, enabled: bool, url: &str) -> ConfigStore {
    let mut config = Config::default();
    config.memospot.remote.enabled = Some(enabled);
    config.memospot.remote.url = Some(url.to_string());
    store_with(dir, config.clone(), config)
}
