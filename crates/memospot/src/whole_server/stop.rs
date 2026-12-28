//! Stop leg for whole-server operations: stop the bound server
//! and mint a stopped proof strong enough to mutate the database
//! pair, with one direct checkpoint retry. Also owns the journal
//! stopped-proof sequence shared with crash recovery.

use super::{LegPhase, OperationSession};
use crate::managed_server::{RecoveryClearKind, StopOutcome, TerminationOutcome};
use crate::paired_backup::{ScanVerification, StoppedProof};
use crate::runtime_config::AppState;
use crate::server_restart::stop_refusal_error;
use std::path::Path;
use url::Url;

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
/// enough to mutate the database pair, alongside whether a
/// server was running before the stop.
///
/// `was_running` is captured from the first stop outcome, not
/// derived from the returned proof: a clean stop whose verifying
/// checkpoint failed gets one direct checkpoint retry (a second
/// stop's outcome discards the checkpoint result, so the retry
/// observes the checkpoint itself), then a confirming second
/// stop — and that second stop reports not-running even though
/// the first demonstrably stopped a running server. Callers that
/// restart afterwards (manual create, restore aborts) gate on
/// this bool so a previously stopped server stays stopped.
pub(crate) async fn stop_with_proof(
    state: &AppState,
    session: &dyn OperationSession,
    db_file: &Path,
    phase: LegPhase,
) -> Result<(StoppedProof, bool), StopLegError> {
    session.set_leg_phase(phase);
    let bound = state.runtime_snapshot();
    if !bound.active_server.target.is_managed() {
        // The journal proof rule applies here too: a NoRecord
        // clear alone never proves ownership (spawn precedes
        // PID-save), so this branch runs the same scan +
        // bound-port responder sequence as journal recovery
        // instead of accepting `from_recovery_outcome` wholesale.
        let paths = crate::server_updater::updater_paths(&bound.paths.memospot_data);
        // Only the override path is scanned here. The fallback
        // snapshot shape that could justify also scanning a
        // bundled-search candidate (bound to the active path
        // with no explicit binary path) always carries a
        // managed target, so it never reaches this non-managed
        // branch; scanning a search result here could terminate
        // an unrelated system Memos process no operation spawned.
        let binaries = vec![paths.active_binary.clone()];
        let proof = journal_stopped_proof(state, &binaries, bound.memos.port, &bound.memos)
            .await
            .map_err(StopLegError::Critical)?;
        return Ok((proof, proof.was_running()));
    }

    let outcome = state.managed_memos_server.stop_for_restart().await;
    if let Some(proof) = StoppedProof::from_stop_outcome(&outcome) {
        let was_running = matches!(outcome, StopOutcome::CleanStop { .. });
        return Ok((proof, was_running));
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
            let proof = StoppedProof::from_stop_outcome(&second).ok_or_else(|| {
                StopLegError::Critical(format!(
                    "the previous Memos server could not be verified stopped \
                     after a verified checkpoint ({})",
                    stop_refusal_error(&second)
                ))
            })?;
            // The first stop was a clean stop of a running server.
            Ok((proof, true))
        }
        other => Err(StopLegError::Critical(stop_refusal_error(&other))),
    }
}

/// The journal stopped-proof sequence. `bound_port` is the
/// journal's recorded port when one exists; without it only a
/// record clear or a terminated scan hit can prove ownership.
///
/// Record recovery, then a process scan by verified executable
/// identity, then the bound-port responder check: a restore may
/// only run on a stopped proof — a record recovery clear other
/// than `NoRecord`, a scan-found target process terminated by
/// verified identity, or an empty scan plus no responder on the
/// journal's bound port. `NoRecord` alone never proves anything
/// (spawn precedes PID-save), and a corrupt journal mints no
/// proof from a guessed port.
///
/// `binaries` names every executable the crashed operation could
/// have spawned (the override binary and, for a bundled adopt, the
/// resolved bundled binary outside `active/`). Scanning only the
/// override path would miss a surviving adopted server and could
/// mint an absent proof while it still owns the database.
pub(crate) async fn journal_stopped_proof(
    state: &AppState,
    binaries: &[std::path::PathBuf],
    bound_port: Option<u16>,
    current_memos: &config::Memos,
) -> Result<StoppedProof, String> {
    let mut recovery_memos = current_memos.clone();
    if let Some(port) = bound_port {
        recovery_memos.port = Some(port);
    }
    let outcome = state
        .managed_memos_server
        .recover_recorded_server(&recovery_memos)
        .await;
    if matches!(
        outcome.clear_kind(),
        Some(
            RecoveryClearKind::TerminatedVerified
                | RecoveryClearKind::RecordGoneNoResponder
                | RecoveryClearKind::VerifiedOtherNoResponder
        )
    ) && let Some(proof) = StoppedProof::from_recovery_outcome(&outcome)
    {
        return Ok(proof);
    }

    // Scan fallback is narrow: a found target process may be
    // terminated by verified identity under any non-accepted
    // outcome, but an EMPTY scan mints the absent proof only for
    // the NoRecord clear. Blocked, unmanaged-responder, and
    // unverifiable outcomes with no scan hit stay refused — a
    // hung server that answers no ping may still own the
    // database, and absence of the scanned processes does not
    // disprove it.
    let mut found: Vec<(crate::managed_server::ProcessIdentity, std::path::PathBuf)> =
        Vec::new();
    for binary in binaries {
        let Some(scan) = state.managed_memos_server.scan_for_executable(binary).await else {
            return Err(
                "processes could not be enumerated; recovery refused instead of guessing"
                    .to_string(),
            );
        };
        found.extend(scan.into_iter().map(|identity| (identity, binary.clone())));
    }
    if !found.is_empty() {
        let mut all_stopped = true;
        let mut unstopped_path: Option<&Path> = None;
        for (identity, binary) in &found {
            let outcome = state
                .managed_memos_server
                .terminate_identity(*identity, binary)
                .await;
            if !matches!(
                outcome,
                TerminationOutcome::Exited | TerminationOutcome::NotRunning
            ) {
                all_stopped = false;
                unstopped_path = Some(binary);
            }
        }
        if all_stopped {
            return Ok(StoppedProof::from_scan_verification(
                ScanVerification::Terminated,
            ));
        }
        return Err(format!(
            "a Memos server running {} could not be stopped; recovery refused",
            unstopped_path
                .map(|path| path.display().to_string())
                .unwrap_or_default()
        ));
    }

    if !matches!(outcome.clear_kind(), Some(RecoveryClearKind::NoRecord)) {
        return Err(format!(
            "the recorded Memos server could not be cleared (recovery: {outcome:?}) \
             and no target process was found; recovery refused"
        ));
    }

    let Some(port) = bound_port.filter(|port| *port != 0) else {
        return Err(
            "no recorded server could be cleared and no bound port is known".to_string(),
        );
    };
    let url = Url::parse(&format!("http://localhost:{port}/"))
        .map_err(|error| format!("invalid journal port {port}: {error}"))?;
    if state.managed_memos_server.ping(&url, 2_000).await {
        return Err(format!(
            "a server still answers on the journal port {port}; recovery refused"
        ));
    }
    Ok(StoppedProof::from_scan_verification(
        ScanVerification::AbsentNoResponder,
    ))
}
