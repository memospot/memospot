//! Managed Memos server status shared by the startup tasks and readers.
//!
//! One owner for the two facts readers need: the reported Memos version
//! and a spawn failure. Clones alias the same cells and signal, so a
//! transition recorded through any clone is observable through every
//! other clone. Recording a spawn failure stores the failure before
//! signalling waiters.

#[cfg(test)]
mod tests;

use crate::runtime_config::ServerSpawnFailure;
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;

/// Status of the Managed Memos server for this process.
///
/// Written once by the spawn task (failure) and once by the readiness
/// task (version); read by the menu, event dispatch, and the loader
/// commands. Both values stay [`None`] until their writer delivers.
#[derive(Clone, Default)]
pub struct ServerStatus {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    version: RwLock<Option<String>>,
    spawn_failure: RwLock<Option<ServerSpawnFailure>>,
    spawn_failed: Notify,
}

impl ServerStatus {
    /// Record the Memos version reported by the readiness probe.
    pub fn record_version(&self, version: String) {
        *self.inner.version.write().expect("version lock poisoned") = Some(version);
    }

    /// Clear a recorded spawn failure.
    ///
    /// A successful (re)spawn or readiness delivery makes any
    /// earlier failure stale: the loader must stop reporting it.
    /// The next spawn failure, if any, records afresh.
    pub fn clear_spawn_failure(&self) {
        *self
            .inner
            .spawn_failure
            .write()
            .expect("spawn failure lock poisoned") = None;
    }

    /// Record a Managed Memos server spawn failure and wake waiters.
    pub fn record_spawn_failure(&self, failure: ServerSpawnFailure) {
        *self
            .inner
            .spawn_failure
            .write()
            .expect("spawn failure lock poisoned") = Some(failure);
        self.inner.spawn_failed.notify_waiters();
    }

    /// The reported Memos version, if the readiness probe delivered one.
    pub fn version(&self) -> Option<String> {
        self.inner
            .version
            .read()
            .expect("version lock poisoned")
            .clone()
    }

    /// The recorded spawn failure, if the spawn task failed.
    pub fn spawn_failure(&self) -> Option<ServerSpawnFailure> {
        self.inner
            .spawn_failure
            .read()
            .expect("spawn failure lock poisoned")
            .clone()
    }

    /// Wait until a spawn failure has been recorded, returning it.
    ///
    /// The failure is cloned out of the cell in the same step that
    /// observes it, so a concurrent `clear_spawn_failure` can never
    /// turn a completed wait into a missing value (callers must not
    /// re-read the cell after waiting). Returns immediately when a
    /// failure was already recorded. A failure recorded for a
    /// non-managed target never happens, so waiters on such targets
    /// pend until dropped.
    pub async fn wait_spawn_failure(&self) -> ServerSpawnFailure {
        loop {
            // Keep creation above the cell check: `notified()` snapshots
            // tokio's `notify_waiters` generation, guaranteeing delivery
            // of a racing broadcast on first poll, before registration.
            let notified = self.inner.spawn_failed.notified();
            if let Some(failure) = self.spawn_failure() {
                return failure;
            }
            notified.await;
        }
    }
}
