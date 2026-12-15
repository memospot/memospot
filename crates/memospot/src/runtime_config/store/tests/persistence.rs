use super::super::*;
use crate::runtime_config::test_support::{default_store, patch, store_with};
use serde_json::json;
use tempfile::TempDir;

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
