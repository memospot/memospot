use super::*;
use crate::runtime_config::ConfigStore;
use crate::runtime_config::test_support::{default_store, patch, store_with};
use config::Config;
use serde_json::json;
use tempfile::TempDir;

fn queue_for(store: &ConfigStore) -> WindowStateQueue {
    WindowStateQueue::new(
        store.clone(),
        store
            .snapshot()
            .current
            .memospot
            .window
            .maximized
            .unwrap_or_default(),
    )
}

fn saved_window_state(store: &ConfigStore) -> WindowState {
    let window = store.snapshot().current.memospot.window.clone();
    WindowState {
        maximized: window.maximized.unwrap_or_default(),
        width: window.width.unwrap_or_default(),
        height: window.height.unwrap_or_default(),
        x: window.x.unwrap_or_default(),
        y: window.y.unwrap_or_default(),
    }
}

#[tokio::test]
async fn queued_window_updates_are_flushed_before_persistence() {
    // GIVEN a store with a window-state queue.
    let dir = TempDir::new().expect("tempdir");
    let store = default_store(&dir);

    // WHEN a window state is queued and flushed THEN it is merged.
    let queue = queue_for(&store);
    queue.queue(WindowState {
        maximized: false,
        width: 1440,
        height: 900,
        x: 42,
        y: 24,
    });
    queue.flush().await;

    // THEN the geometry is in the current configuration.
    let snapshot = store.snapshot();
    let window = &snapshot.current.memospot.window;
    assert_eq!(window.maximized, Some(false));
    assert_eq!(window.width, Some(1440));
    assert_eq!(window.height, Some(900));
    assert_eq!(window.x, Some(42));
    assert_eq!(window.y, Some(24));
}

#[tokio::test]
async fn window_events_keep_saved_maximized_preference_and_restored_geometry() {
    // GIVEN a maximized store with a window-state queue.
    let dir = TempDir::new().expect("tempdir");
    let mut config = Config::default();
    config.memospot.window.maximized = Some(true);
    let store = store_with(&dir, config.clone(), config);
    let maximized = WindowState {
        maximized: true,
        width: 3904,
        height: 2304,
        x: 0,
        y: 0,
    };
    let restored = WindowState {
        maximized: false,
        width: 1440,
        height: 900,
        x: 42,
        y: 24,
    };

    // WHEN settings unmaximize THEN window events without a toggle
    // keep the saved preference and restored geometry.
    // NOTE: the queue is created before the patch, as in production
    // (startup construction seeds the observed state; later settings
    // patches intentionally do not reseed it).
    let queue = queue_for(&store);
    store
        .apply_patch_and_persist(&patch("/memospot/window/maximized", json!(false)))
        .await
        .expect("patch should succeed");
    let before = saved_window_state(&store);
    queue.queue(maximized);
    queue.flush().await;
    assert_eq!(saved_window_state(&store), before);

    // WHEN a restore-then-maximize sequence arrives THEN the toggle
    // writes maximized while geometry stays restored.
    queue.queue(restored);
    queue.flush().await;
    queue.queue(maximized);
    queue.flush().await;
    assert_eq!(
        saved_window_state(&store),
        WindowState {
            maximized: true,
            ..restored
        }
    );
}
