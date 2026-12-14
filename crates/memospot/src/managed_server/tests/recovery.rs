use crate::managed_server::test_support::*;
use crate::managed_server::{RecoveryOutcome, TerminationOutcome};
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

    assert_eq!(outcome, RecoveryOutcome::Clear);
    assert_eq!(harness_.state.journal(), Vec::<String>::new());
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

    assert_eq!(outcome, RecoveryOutcome::Clear);
    assert_eq!(
        harness_.state.journal(),
        vec!["terminate_pid:4242".to_string()]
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
fn recover_not_running_clears_without_ping() {
    // GIVEN a leftover PID file whose recorded process is gone, while
    // something else would still answer on the previous port
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    *harness_
        .state
        .termination_outcome
        .lock()
        .expect("outcome lock") = TerminationOutcome::NotRunning;
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it clears without probing the port: a
    // standalone server there must not block startup
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::Clear);
    assert_eq!(
        harness_.state.journal(),
        vec!["terminate_pid:4242".to_string()]
    );
}

#[test]
fn recover_refused_falls_back_to_ping_and_clears() {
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
        .expect("outcome lock") = TerminationOutcome::Refused;
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it terminates first, pings only to
    // arbitrate the dispute, and still clears: the ping alone
    // never blocks startup
    let outcome = server.recover_orphaned(&previous_memos());

    assert_eq!(outcome, RecoveryOutcome::Clear);
    assert_eq!(
        harness_.state.journal(),
        vec![
            "terminate_pid:4242".to_string(),
            "ping:http://localhost:5230/:2000".to_string(),
        ]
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
        harness_.state.journal(),
        vec!["terminate_pid:4242".to_string()]
    );
    // AND the PID file is untouched for the next attempt
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242 1700000000"
    );
}

#[test]
fn recover_passes_expected_binary_from_previous_settings() {
    // GIVEN previous-run settings naming a custom Memos binary and a
    // recorded process that is no longer running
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
    let previous = Memos {
        binary_path: Some(custom_binary.to_string_lossy().to_string()),
        ..previous_memos()
    };

    // WHEN recovery runs THEN termination receives that binary as
    // the expected executable for the legacy record
    let outcome = server.recover_orphaned(&previous);

    assert_eq!(outcome, RecoveryOutcome::Clear);
    assert_eq!(
        *harness_
            .state
            .terminated_expected_binaries
            .lock()
            .expect("expected binaries lock"),
        vec![Some(custom_binary)]
    );
}
