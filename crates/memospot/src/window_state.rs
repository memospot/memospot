//! Coalesced runtime-owned window-state merging.
//!
//! Window resize/move events fire far more often than the configuration
//! should be rewritten. [`WindowStateQueue`] keeps only the latest pending
//! [`WindowState`], merges it through the store's serialized
//! read-modify-write path, and drains before shutdown persistence.

use crate::runtime_config::ConfigStore;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Runtime-owned window state queued from the Tauri event loop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowState {
    pub maximized: bool,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
}

/// Coalescing queue for runtime-owned window state.
///
/// Owns a [`ConfigStore`] clone and merges through its
/// `update_runtime_owned_fields`, so window updates serialize with
/// settings and locale writes instead of clobbering them.
#[derive(Clone)]
pub struct WindowStateQueue {
    store: ConfigStore,
    pending: Arc<Mutex<Option<WindowState>>>,
    scheduled: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
    /// Last maximized state observed on the live window. `maximized` is only
    /// written when the window actually toggles, so routine resize/move events
    /// (frequent on GNOME) don't clobber the preference saved from settings.
    observed_maximized: Arc<AtomicBool>,
}

impl WindowStateQueue {
    pub fn new(store: ConfigStore, maximized: bool) -> Self {
        Self {
            store,
            pending: Arc::new(Mutex::new(None)),
            scheduled: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(tokio::sync::Notify::new()),
            observed_maximized: Arc::new(AtomicBool::new(maximized)),
        }
    }

    /// Queue the latest runtime-owned window state without blocking the event loop.
    pub fn queue(&self, window_state: WindowState) {
        *self.pending.lock().expect("window state lock poisoned") = Some(window_state);

        if self.scheduled.swap(true, Ordering::AcqRel) {
            return;
        }

        let queue = self.clone();
        tauri::async_runtime::spawn(async move {
            queue.process().await;
        });
    }

    async fn process(&self) {
        loop {
            let window_state = self
                .pending
                .lock()
                .expect("window state lock poisoned")
                .take();

            let Some(window_state) = window_state else {
                self.scheduled.store(false, Ordering::Release);
                let has_pending = self
                    .pending
                    .lock()
                    .expect("window state lock poisoned")
                    .is_some();
                if has_pending && !self.scheduled.swap(true, Ordering::AcqRel) {
                    continue;
                }
                self.notify.notify_waiters();
                return;
            };

            let maximized_toggled = self
                .observed_maximized
                .swap(window_state.maximized, Ordering::AcqRel)
                != window_state.maximized;
            self.store
                .update_runtime_owned_fields(|config| {
                    if maximized_toggled {
                        config.memospot.window.maximized = Some(window_state.maximized);
                    }
                    // Keep the restored geometry while maximized. A screen-sized
                    // window gets auto-maximized by GNOME on the next start, which
                    // would override `maximized: false`.
                    if window_state.maximized {
                        return;
                    }
                    config.memospot.window.width = Some(window_state.width);
                    config.memospot.window.height = Some(window_state.height);
                    config.memospot.window.x = Some(window_state.x);
                    config.memospot.window.y = Some(window_state.y);
                })
                .await;
        }
    }

    /// Wait until queued runtime-owned window updates have been merged.
    pub async fn flush(&self) {
        loop {
            // Keep creation above the flag checks: `notified()` snapshots tokio's
            // `notify_waiters` generation, guaranteeing delivery of a racing
            // broadcast on first poll, before registration.
            // <https://docs.rs/tokio/latest/tokio/sync/struct.Notify.html#method.notified>
            let notified = self.notify.notified();
            let has_pending = self
                .pending
                .lock()
                .expect("window state lock poisoned")
                .is_some();
            let is_scheduled = self.scheduled.load(Ordering::Acquire);
            if !has_pending && !is_scheduled {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests;
