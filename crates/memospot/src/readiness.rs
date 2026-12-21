//! Shared post-ready routine for the managed Memos server.
//!
//! One owner of the version handoff on every successful (re)start:
//! poll API readiness, store the reported version, clear any stale
//! spawn failure, and refresh the Help-menu Memos version entry.
//! Cold startup races this routine against nothing else (it returns
//! the spawn failure itself); the hot-restart operation consumes
//! the same typed outcome.

use crate::memos_api;
use crate::menu;
use crate::runtime_config::ServerSpawnFailure;
use crate::server_status::ServerStatus;
use tauri::{AppHandle, Runtime};
use url::Url;

/// Why the post-ready routine did not deliver a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadyError {
    /// The spawn task recorded a failure; no version will arrive
    /// from that attempt. Carries the recorded failure.
    SpawnFailed(ServerSpawnFailure),
    /// The readiness probe timed out without a version.
    NotReady,
}

impl std::fmt::Display for ReadyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpawnFailed(failure) => {
                write!(f, "Memos server spawn failed: {}", failure.error)
            }
            Self::NotReady => write!(f, "Memos server did not become ready"),
        }
    }
}

impl std::error::Error for ReadyError {}

/// Wait for the server at `url` to report ready, then record the
/// version, clear any stale spawn failure, and refresh the
/// Help-menu version entry. Returns the reported version.
pub async fn await_ready<R: Runtime>(
    app: &AppHandle<R>,
    status: &ServerStatus,
    url: &Url,
) -> Result<String, ReadyError> {
    tokio::select! {
        biased;
        version = memos_api::wait_api_ready(url) => {
            match version {
                Some(version) => {
                    status.record_version(version.clone());
                    status.clear_spawn_failure();
                    menu::update_memos_version_entry(app, &version);
                    Ok(version)
                }
                None => Err(ReadyError::NotReady),
            }
        }
        // Spawn failed: no version will arrive. The recorded
        // failure rides the wait itself (cloned out under the same
        // observation), so a concurrent clear on another restart
        // leg can never turn this into a missing value. The loader
        // reads the recorded failure itself.
        failure = status.wait_spawn_failure() => Err(ReadyError::SpawnFailed(failure)),
    }
}
