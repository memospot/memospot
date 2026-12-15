use super::super::*;
use super::support::*;
use crate::runtime_config::test_support::{default_store, patch};
use serde_json::json;
use tempfile::TempDir;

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
        .apply_patch_and_persist(&patch("/memospot/remote/user_agent", json!("custom-agent")))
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
