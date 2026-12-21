use crate::runtime_config::store::is_local_intended;
use crate::runtime_config::test_support::{default_store, patch};
use config::Config;
use json_patch::Patch;
use serde_json::json;
use tempfile::TempDir;

#[cfg(debug_assertions)]
#[test]
fn local_intended_uses_the_debug_effective_port() {
    // GIVEN saved configs whose remote URL pins localhost at the
    // saved port versus the debug-bumped effective port
    let mut at_saved = Config::default();
    at_saved.memospot.remote.enabled = Some(true);
    at_saved.memospot.remote.url = Some("http://localhost:5230/".to_string());
    let mut at_effective = at_saved.clone();
    at_effective.memospot.remote.url = Some("http://localhost:5231/".to_string());
    let mut saved_bumped = at_saved.clone();
    saved_bumped.memos.port = Some(5231);

    // WHEN classified THEN the equivalence compares against the
    // debug-effective port (saved + 1), matching resolution
    assert!(!is_local_intended(&at_saved));
    assert!(is_local_intended(&at_effective));
    assert!(!is_local_intended(&saved_bumped));

    // AND the maximum port saturates to itself instead of overflowing
    let mut at_max = at_saved.clone();
    at_max.memos.port = Some(65535);
    at_max.memospot.remote.url = Some("http://localhost:65535/".to_string());
    assert!(is_local_intended(&at_max));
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

#[tokio::test]
async fn local_server_start_change_classifies_as_hot_restart_needed() {
    // GIVEN the default (local managed) configuration
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);

    // WHEN a server-start field changes locally THEN the save
    // reports both the baseline divergence and the hot restart
    let result = store
        .apply_patch_and_persist(&patch("/memos/port", json!(9999)))
        .await
        .expect("patch should succeed");
    assert!(result.result.restart_required);
    assert!(result.result.server_hot_restart_needed);

    // WHEN only a live field changes next THEN no hot restart fires
    let result = store
        .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
        .await
        .expect("patch should succeed");
    assert!(result.result.restart_required);
    assert!(!result.result.server_hot_restart_needed);
}

#[tokio::test]
async fn remote_switch_in_the_same_save_never_classifies_as_hot() {
    // GIVEN the default (local managed) configuration
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);

    // WHEN a save changes a server-start field AND switches to a
    // remote target THEN it stays full-restart-required only
    let patch: Patch = serde_json::from_value(json!([
        { "op": "replace", "path": "/memos/port", "value": 9999 },
        { "op": "replace", "path": "/memospot/remote/url", "value": "https://example.com/" },
        { "op": "replace", "path": "/memospot/remote/enabled", "value": true },
    ]))
    .expect("test patch should be valid");
    let result = store
        .apply_patch_and_persist(&patch)
        .await
        .expect("patch should succeed");
    assert!(result.result.restart_required);
    assert!(!result.result.server_hot_restart_needed);
}

#[tokio::test]
async fn absorbing_a_hot_snapshot_clears_only_the_hot_divergence() {
    // GIVEN a hot-tier port change saved against the baseline
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);
    let result = store
        .apply_patch_and_persist(&patch("/memos/port", json!(9999)))
        .await
        .expect("patch should succeed");
    assert!(result.result.restart_required);

    // WHEN the probed port persists into current only (the
    // conditional runtime-owned path) THEN the divergence survives
    // until absorption itself moves the baseline
    store
        .replace_current_port_if_unchanged(Some(9999), 6123)
        .await;
    assert_eq!(store.snapshot().current.memos.port, Some(6123));
    assert!(store.restart_required_now());

    // WHEN the applied snapshot then absorbs into the baseline
    // THEN later saves no longer report the absorbed fields
    let applied: Config = (*store.snapshot().current).clone();
    store.absorb_hot_restart_baseline(&applied).await;
    assert!(!store.restart_required_now());

    let result = store
        .apply_patch_and_persist(&patch("/memospot/window/theme", json!("dark")))
        .await
        .expect("patch should succeed");
    assert!(!result.result.restart_required);
    assert!(!result.result.server_hot_restart_needed);

    // WHEN a genuine full-restart field diverges afterwards THEN
    // absorption of a later hot snapshot never clears it
    let result = store
        .apply_patch_and_persist(&patch("/memospot/window/maximized", json!(true)))
        .await
        .expect("patch should succeed");
    assert!(result.result.restart_required);
    let applied: Config = (*store.snapshot().current).clone();
    store.absorb_hot_restart_baseline(&applied).await;
    assert!(store.restart_required_now());
}

#[tokio::test]
async fn probed_port_persist_never_moves_the_baseline_or_clobbers_a_later_save() {
    // GIVEN a saved port change against the startup baseline
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);
    store
        .apply_patch_and_persist(&patch("/memos/port", json!(9999)))
        .await
        .expect("patch should succeed");
    assert!(store.restart_required_now());

    // WHEN the probed port (different from the saved one) persists
    // conditional on the current value still being the captured
    // candidate THEN only current moves to the replacement and
    // the divergence survives for the success absorb
    store
        .replace_current_port_if_unchanged(Some(9999), 8888)
        .await;
    assert_eq!(store.snapshot().current.memos.port, Some(8888));
    assert!(store.restart_required_now());

    // WHEN a later save changes the port during the operation
    // THEN a stale conditional persist cannot overwrite it
    store
        .apply_patch_and_persist(&patch("/memos/port", json!(7777)))
        .await
        .expect("patch should succeed");
    store
        .replace_current_port_if_unchanged(Some(8888), 9999)
        .await;
    assert_eq!(store.snapshot().current.memos.port, Some(7777));
    assert!(store.restart_required_now());

    // WHEN the later save's own apply absorbs THEN the divergence
    // clears against its snapshot, not the stale candidate
    let applied: Config = (*store.snapshot().current).clone();
    store.absorb_hot_restart_baseline(&applied).await;
    assert!(!store.restart_required_now());
}
