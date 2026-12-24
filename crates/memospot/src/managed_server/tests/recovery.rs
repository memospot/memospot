use crate::managed_server::test_support::*;
use crate::managed_server::{RecoveryClearKind, RecoveryOutcome, TerminationOutcome};
use config::Memos;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn recover_without_pid_file_never_probes() {
    // GIVEN no PID file from a previous run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN nothing is terminated or probed
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::Clear(RecoveryClearKind::NoRecord));
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        0
    );
}

#[test]
fn recover_terminates_recorded_identity_without_ping_response() {
    // GIVEN a leftover PID file holding a recorded process identity
    // whose server no longer responds, as with a hung orphan
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN the recorded identity is terminated
    // first, without any ping
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::TerminatedVerified)
    );
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        0
    );
    assert_eq!(
        *harness_
            .state
            .terminated_identities
            .lock()
            .expect("terminated lock"),
        vec![spawned_identity(4242)]
    );
    // AND the PID file is left for the next start to overwrite
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242 1700000000"
    );
}

#[test]
fn recover_not_running_with_responder_reports_unmanaged() {
    // GIVEN a leftover PID file whose recorded process is gone, while
    // a server answers on the previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it probes the port and reports the
    // responder without blocking: the ping alone never blocks startup
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::UnmanagedResponder { port: 5230 });
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        1
    );
}

#[test]
fn recover_not_running_without_responder_clears() {
    // GIVEN a leftover PID file whose recorded process is gone and
    // nothing answers on the previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN it probes and clears
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::RecordGoneNoResponder)
    );
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        1
    );
}

#[test]
fn recover_refused_with_responder_reports_unmanaged() {
    // GIVEN a leftover PID file whose live process does not match
    // the recorded identity, while a server responds on the
    // previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::VerifiedOtherProcess;
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it terminates first, pings to arbitrate
    // the dispute, and reports the responder without blocking
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::UnmanagedResponder { port: 5230 });
    // Termination is dispatched before the probe arbitrates.
    let journal = harness_.state.journal();
    let terminate_position = journal
        .iter()
        .position(|entry| entry == "terminate_pid:4242")
        .expect("termination should be recorded");
    let ping_position = journal
        .iter()
        .position(|entry| entry == "ping:http://localhost:5230/:2000")
        .expect("probe should be recorded");
    assert!(terminate_position < ping_position);
}

#[test]
fn recover_unverifiable_without_responder_clears_startup_only() {
    // GIVEN a leftover PID file whose live identity cannot be
    // inspected and nothing answers on the previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    harness_.script_termination_outcome(TerminationOutcome::IdentityUnverifiable);
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN startup still clears (a hung orphan
    // answers nothing either), but the kind records that ownership
    // was never verified, so no restore proof can be built from it
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::UnverifiableNoResponder)
    );
    assert_eq!(
        crate::paired_backup::StoppedProof::from_recovery_outcome(&outcome),
        None
    );
}

#[test]
fn recover_refused_without_responder_clears() {
    // GIVEN a leftover PID file whose live process does not match
    // and nothing answers on the previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::VerifiedOtherProcess;
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN it pings and clears
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::VerifiedOtherNoResponder)
    );
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        1
    );
}

#[test]
fn recover_unterminable_verified_orphan_blocks_and_preserves_pid_file() {
    // GIVEN a leftover PID file whose matching process survived the
    // termination wait
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::TimedOut {
        executable: Some(PathBuf::from("/opt/memos/custom-memos")),
    };
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it blocks with the orphan's port, PID,
    // and executable, without pinging
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(
        outcome,
        RecoveryOutcome::Blocked {
            pid: 4242,
            port: 5230,
            executable: PathBuf::from("/opt/memos/custom-memos"),
        }
    );
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        0
    );
    // AND the PID file is untouched for the next attempt
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242 1700000000"
    );
}

#[test]
fn recover_passes_expected_binary_from_previous_settings() {
    // GIVEN previous-run settings naming a custom Memos binary with
    // surrounding whitespace and a redundant segment, and a recorded
    // process that is no longer running
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, false);
    let custom_binary = dir.path().join("custom-memos");
    let padded = format!(
        "  {}  ",
        dir.path()
            .join("sub")
            .join("..")
            .join("custom-memos")
            .display()
    );
    let previous = Memos {
        binary_path: Some(padded),
        ..previous_memos()
    };

    // WHEN recovery runs THEN termination receives that binary as
    // the expected executable for the legacy record, the same
    // resolution startup applies to a configured path
    let outcome = server.recover_orphaned(&previous);

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::RecordGoneNoResponder)
    );
    assert_eq!(
        *harness_
            .state
            .terminated_expected_binaries
            .lock()
            .expect("expected binaries lock"),
        vec![Some(custom_binary)]
    );
}

#[test]
fn recover_uses_recorded_port_for_probe() {
    // GIVEN a JSON record whose bound port differs from the configured
    // previous port, and a responder on the bound port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let record = serde_json::json!({
        "pid": 4242,
        "start_time": 1_700_000_000u64,
        "port": 5240,
    });
    std::fs::write(&harness_.pid_file, record.to_string()).expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it probes the recorded port, not the
    // configured one, and reports that port
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::UnmanagedResponder { port: 5240 });
    assert_eq!(harness_.state.journal_count("terminate_pid:4242"), 1);
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5240/:2000"),
        1
    );
    assert_eq!(
        harness_
            .state
            .journal_count("ping:http://localhost:5230/:2000"),
        0
    );
}

#[test]
fn recover_prefers_recorded_executable_over_settings() {
    // GIVEN a JSON record with an executable and previous-run settings
    // naming a different binary, as after the configuration changed
    // between runs
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let persisted = dir.path().join("persisted-memos");
    let record = serde_json::json!({
        "pid": 4242,
        "executable": persisted.to_string_lossy(),
    });
    std::fs::write(&harness_.pid_file, record.to_string()).expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, false);
    let configured = dir.path().join("configured-memos");
    let previous = Memos {
        binary_path: Some(configured.to_string_lossy().to_string()),
        ..previous_memos()
    };

    // WHEN recovery runs THEN termination receives the recorded
    // executable, which is what the orphan actually runs
    let outcome = server.recover_orphaned(&previous);

    assert_eq!(
        outcome,
        RecoveryOutcome::Clear(RecoveryClearKind::RecordGoneNoResponder)
    );
    assert_eq!(
        *harness_
            .state
            .terminated_expected_binaries
            .lock()
            .expect("expected binaries lock"),
        vec![Some(persisted)]
    );
}
