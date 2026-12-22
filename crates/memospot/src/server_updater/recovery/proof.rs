//! Journal stopped-proof sequence for recovery: record
//! recovery, process scan by verified executable identity,
//! and the bound-port responder check.

use crate::managed_server::{RecoveryClearKind, TerminationOutcome};
use crate::paired_backup::{ScanVerification, StoppedProof};
use crate::runtime_config::AppState;
use std::path::Path;
use url::Url;

/// The journal stopped-proof sequence. `bound_port` is the
/// journal's recorded port when one exists; without it only a
/// record clear or a terminated scan hit can prove ownership.
pub(crate) async fn journal_stopped_proof(
    state: &AppState,
    override_binary: &Path,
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

    // Scan fallback is narrow: a found override process may be
    // terminated by verified identity under any non-accepted
    // outcome, but an EMPTY scan mints the absent proof only for
    // the NoRecord clear. Blocked, unmanaged-responder, and
    // unverifiable outcomes with no scan hit stay refused — a
    // hung server that answers no ping may still own the
    // database, and absence of the override process does not
    // disprove it.
    let Some(found) = state
        .managed_memos_server
        .scan_for_executable(override_binary)
        .await
    else {
        return Err(
            "processes could not be enumerated; recovery refused instead of guessing"
                .to_string(),
        );
    };
    if !found.is_empty() {
        let mut all_stopped = true;
        for identity in found {
            let outcome = state
                .managed_memos_server
                .terminate_identity(identity, override_binary)
                .await;
            if !matches!(
                outcome,
                TerminationOutcome::Exited | TerminationOutcome::NotRunning
            ) {
                all_stopped = false;
            }
        }
        if all_stopped {
            return Ok(StoppedProof::from_scan_verification(
                ScanVerification::Terminated,
            ));
        }
        return Err(format!(
            "a Memos server running {} could not be stopped; recovery refused",
            override_binary.display()
        ));
    }

    if !matches!(outcome.clear_kind(), Some(RecoveryClearKind::NoRecord)) {
        return Err(format!(
            "the recorded Memos server could not be cleared (recovery: {outcome:?}) \
             and no override process was found; recovery refused"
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
