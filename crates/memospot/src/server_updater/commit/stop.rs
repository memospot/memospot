//! Stop leg for swap operations: stop the bound server and
//! mint a stopped proof strong enough to mutate the database
//! pair, with one direct checkpoint retry.

use crate::managed_server::StopOutcome;
use crate::paired_backup::StoppedProof;
use crate::runtime_config::AppState;
use crate::server_restart::stop_refusal_error;
use crate::server_updater::session::{OperationPhase, ServerUpdaterSession};
use std::path::Path;

/// How the stop leg ended without a usable stopped proof.
#[derive(Debug)]
pub(crate) enum StopLegError {
    /// A clean stop whose checkpoint still could not verify
    /// after one retry: abort pre-backup and restart the old
    /// snapshot (the old server did exit).
    CheckpointFailed(String),
    /// Ownership unresolved (survivor, refused, or recorded
    /// server not cleared): critical, nothing else may proceed.
    Critical(String),
}

impl std::fmt::Display for StopLegError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CheckpointFailed(detail) => write!(f, "{detail}"),
            Self::Critical(detail) => write!(f, "{detail}"),
        }
    }
}

/// Stop the bound server and return a stopped proof strong
/// enough to mutate the database pair. A clean stop whose
/// verifying checkpoint failed gets one direct checkpoint retry
/// (a second stop's outcome discards the checkpoint result, so
/// the retry observes the checkpoint itself), then a confirming
/// second stop.
pub(crate) async fn stop_with_proof(
    state: &AppState,
    session: &ServerUpdaterSession,
    db_file: &Path,
    phase: OperationPhase,
) -> Result<StoppedProof, StopLegError> {
    session.set_phase(phase);
    let bound = state.runtime_snapshot();
    if !bound.active_server.target.is_managed() {
        // The journal proof rule applies here too: a NoRecord
        // clear alone never proves ownership (spawn precedes
        // PID-save), so this branch runs the same scan +
        // bound-port responder sequence as journal recovery
        // instead of accepting `from_recovery_outcome` wholesale.
        let paths = crate::server_updater::updater_paths(&bound.paths.memospot_data);
        return crate::server_updater::recovery::journal_stopped_proof(
            state,
            &paths.active_binary,
            bound.memos.port,
            &bound.memos,
        )
        .await
        .map_err(StopLegError::Critical);
    }

    let outcome = state.managed_memos_server.stop_for_restart().await;
    if let Some(proof) = StoppedProof::from_stop_outcome(&outcome) {
        return Ok(proof);
    }
    match outcome {
        StopOutcome::CleanStop { .. } => {
            crate::sqlite::checkpoint_verified(db_file)
                .await
                .map_err(|error| {
                    StopLegError::CheckpointFailed(format!(
                        "the previous Memos server stopped but its database \
                         checkpoint could not be verified: {error}"
                    ))
                })?;
            let second = state.managed_memos_server.stop_for_restart().await;
            StoppedProof::from_stop_outcome(&second).ok_or_else(|| {
                StopLegError::Critical(format!(
                    "the previous Memos server could not be verified stopped \
                     after a verified checkpoint ({})",
                    stop_refusal_error(&second)
                ))
            })
        }
        other => Err(StopLegError::Critical(stop_refusal_error(&other))),
    }
}
