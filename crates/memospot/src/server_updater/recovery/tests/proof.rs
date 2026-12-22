use super::super::*;
use crate::managed_server::{ProcessIdentity, TerminationOutcome};
use crate::paired_backup::{
    BinaryOrigin, BinarySource, CreatePairedBackup, hash_file, list_paired_backups,
};
use crate::server_updater::journal::{JournalPhase, JournalRead};
use crate::server_updater::session::OperationPhase;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, db_path_of, fixed_probe, linux_release, make_executable,
    mock_app, test_ports, updater_state, write_database,
};
use sea_orm::ConnectionTrait;
use std::sync::Arc;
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
            &override_path,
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
            &override_path,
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
            &override_path,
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
            &override_path,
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
            &override_path,
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_ok()
    );
    assert!(
        harness_
            .state
            .journal()
            .iter()
            .any(|entry| entry == "terminate_pid:777"),
        "journal: {:?}",
        harness_.state.journal()
    );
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
            &override_path,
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
            &override_path,
            Some(5230),
            &state.runtime_snapshot().memos
        )
        .await
        .is_err()
    );
}
