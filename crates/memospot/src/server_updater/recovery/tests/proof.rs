use super::super::*;
use crate::managed_server::TerminationOutcome;
use tempfile::TempDir;

use super::support::{identity, proof_fixture};

#[tokio::test]
async fn journal_proof_requires_scan_and_responder_evidence() {
    // GIVEN no PID record (the NoRecord clear alone proves
    // nothing) and an empty process scan
    let dir = TempDir::new().expect("tempdir");
    let override_path = dir.path().join("active/memos");

    // WHEN a responder still answers THEN proof is refused
    let (state, _harness_) = proof_fixture(&dir, true, false).await;
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );

    // AND with no responder the absent-scan proof mints
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_) = proof_fixture(&dir, false, false).await;
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_ok()
    );

    // AND without any bound port an empty scan cannot prove
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            None,
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn journal_proof_terminates_scan_hits_by_verified_identity() {
    // GIVEN a scan-found override process
    let dir = TempDir::new().expect("tempdir");
    let override_path = dir.path().join("active/memos");
    let (state, harness_) = proof_fixture(&dir, false, false).await;

    // WHEN termination times out THEN proof is refused
    harness_.script_scan_results(vec![vec![identity(777)]]);
    harness_.script_termination_outcome(TerminationOutcome::TimedOut { executable: None });
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );

    // AND when the verified termination confirms exit THEN the
    // scan proof mints even with a responder script still armed
    // on the ping port (termination already settled ownership)
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = proof_fixture(&dir, true, false).await;
    harness_.script_scan_results(vec![vec![identity(777)]]);
    harness_.script_termination_outcome(TerminationOutcome::Exited);
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_ok()
    );
    assert_eq!(harness_.state.journal_count("terminate_pid:777"), 1);
}

#[tokio::test]
async fn journal_proof_refuses_blocked_and_unverifiable_without_scan_hits() {
    // GIVEN a verified orphan that survives termination
    // (Blocked outcome) and an empty scan
    let dir = TempDir::new().expect("tempdir");
    let override_path = dir.path().join("active/memos");
    let (state, harness_) = proof_fixture(&dir, false, true).await;
    harness_.script_termination_outcome(TerminationOutcome::TimedOut { executable: None });

    // WHEN proof is requested THEN it refuses: a hung survivor
    // answers no ping either, so absence from the scan (its
    // executable is not the override path) proves nothing
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );

    // AND an unverifiable identity inspection likewise refuses
    let dir = TempDir::new().expect("tempdir");
    let (state, harness_) = proof_fixture(&dir, false, true).await;
    harness_.script_termination_outcome(TerminationOutcome::IdentityUnverifiable);
    assert!(
        journal_stopped_proof(
            &state,
            std::slice::from_ref(&override_path),
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn journal_proof_scans_the_adopt_target_binary_besides_the_override() {
    // GIVEN no PID record and an empty scan for the override
    // path (the adopt already removed that tree), but a live
    // process running the bundled target binary the adopt
    // spawned before the crash
    let dir = TempDir::new().expect("tempdir");
    let override_path = dir.path().join("active/memos");
    let target_path = dir.path().join("bundled/memos");
    let (state, harness_) = proof_fixture(&dir, false, false).await;

    // WHEN the proof scans both executables THEN the hit on the
    // target binary is terminated by verified identity and the
    // proof mints — scanning only the deleted override would
    // have missed the surviving server entirely
    harness_.script_scan_results(vec![vec![], vec![identity(888)]]);
    harness_.script_termination_outcome(TerminationOutcome::Exited);
    assert!(
        journal_stopped_proof(
            &state,
            &[override_path, target_path],
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_ok()
    );
    assert_eq!(harness_.state.journal_count("terminate_pid:888"), 1);
}
