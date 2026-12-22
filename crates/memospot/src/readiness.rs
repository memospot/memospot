//! Shared post-ready routine for the managed Memos server.
//!
//! One owner of the version handoff on every successful (re)start:
//! poll API readiness, store the reported version, clear any stale
//! spawn failure, and refresh the Help-menu Memos version entry.
//! Cold startup races this routine against nothing else (it returns
//! the spawn failure itself); the hot-restart operation consumes
//! the same typed outcome.

#[cfg(test)]
mod tests;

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
    /// The server became ready but reported a version that does
    /// not match the expected tag (both sides parse).
    VersionMismatch { expected: String, reported: String },
}

impl std::fmt::Display for ReadyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpawnFailed(failure) => {
                write!(f, "Memos server spawn failed: {}", failure.error)
            }
            Self::NotReady => write!(f, "Memos server did not become ready"),
            Self::VersionMismatch { expected, reported } => write!(
                f,
                "Memos server reported version {reported}, expected {expected}"
            ),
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

/// How a reported server version compares to the expected tag.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VersionGate {
    /// Both sides parse and are equal.
    Match,
    /// Both sides parse and differ: the wrong binary is serving.
    Mismatch,
    /// Either side does not parse: ping plus a non-empty reported
    /// version is accepted as presence proof.
    PresenceOnly,
}

/// Classify a reported version against the expected tag. Shared
/// normalization lives with the release domain logic.
pub(crate) fn version_gate(expected_tag: Option<&str>, reported: &str) -> VersionGate {
    let Some(expected) = expected_tag else {
        return VersionGate::PresenceOnly;
    };
    let (Some(expected), Some(reported)) = (
        crate::server_updater::release::normalize_version(expected),
        crate::server_updater::release::normalize_version(reported),
    ) else {
        return VersionGate::PresenceOnly;
    };
    if expected == reported {
        VersionGate::Match
    } else {
        VersionGate::Mismatch
    }
}

/// Budgeted readiness gate for whole-server swaps: ping
/// `/healthz` in a loop until `budget` elapses, then require a
/// non-empty reported version; when both the expected tag and
/// the reported version parse, a mismatch fails immediately
/// instead of burning the budget. A recorded spawn failure
/// still wins the race at every iteration, so a binary that
/// crashes on spawn never waits out the budget.
///
/// On success the version handoff mirrors [`await_ready`] —
/// record the version, clear any stale spawn failure — except
/// the Help-menu refresh, whose blocking main-thread dispatch
/// callers skip (`update_menu: false`) while shutting down.
///
/// Shutdown ends the wait promptly: once `shutting_down` is
/// set, the next loop boundary returns `NotReady` instead of
/// burning the remaining budget with the main thread blocked
/// in shutdown behind the operation lock.
pub async fn await_ready_budgeted<R: Runtime>(
    app: &AppHandle<R>,
    status: &ServerStatus,
    url: &Url,
    expected_tag: Option<&str>,
    budget: std::time::Duration,
    update_menu: bool,
    shutting_down: &std::sync::atomic::AtomicBool,
) -> Result<String, ReadyError> {
    let deadline = tokio::time::Instant::now() + budget;
    let spawn_failure = status.wait_spawn_failure();
    tokio::pin!(spawn_failure);
    loop {
        if shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ReadyError::NotReady);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ReadyError::NotReady);
        }
        tokio::select! {
            biased;
            failure = &mut spawn_failure => return Err(ReadyError::SpawnFailed(failure)),
            pinged = memos_api::ping_api(url, 1_000, "Memospot") => {
                if !pinged {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    continue;
                }
            }
        }
        if let Ok(reported) = memos_api::query_version(url).await
            && !reported.is_empty()
        {
            match version_gate(expected_tag, &reported) {
                VersionGate::Mismatch => {
                    return Err(ReadyError::VersionMismatch {
                        expected: expected_tag.unwrap_or_default().to_string(),
                        reported,
                    });
                }
                VersionGate::Match | VersionGate::PresenceOnly => {
                    status.record_version(reported.clone());
                    status.clear_spawn_failure();
                    if update_menu {
                        menu::update_memos_version_entry(app, &reported);
                    }
                    return Ok(reported);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}
