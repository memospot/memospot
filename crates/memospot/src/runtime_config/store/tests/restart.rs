use crate::runtime_config::test_support::{default_store, patch};
use serde_json::json;
use tempfile::TempDir;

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
