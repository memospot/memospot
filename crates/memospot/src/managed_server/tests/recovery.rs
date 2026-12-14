use crate::managed_server::test_support::*;
use tempfile::TempDir;

#[test]
fn recover_without_pid_file_never_pings() {
    // GIVEN no PID file from a previous run
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN nothing is probed or killed
    server.recover_orphaned(&previous_memos());

    assert_eq!(harness_.state.journal(), Vec::<String>::new());
}

#[test]
fn recover_ping_false_leaves_pid_file_and_skips_kill() {
    // GIVEN a leftover PID file whose server no longer responds
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = unbound(&harness_, false);

    // WHEN recovery runs THEN it pings once and kills nothing
    server.recover_orphaned(&previous_memos());

    assert_eq!(
        harness_.state.journal(),
        vec!["ping:http://localhost:5230/:2000".to_string()]
    );
    // AND the PID file is left for the next start to overwrite
    assert_eq!(
        std::fs::read_to_string(&harness_.pid_file).expect("pid file contents"),
        "4242"
    );
}

#[test]
fn recover_ping_true_terminates_recorded_pid() {
    // GIVEN a leftover PID file whose server still responds
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it pings, then terminates the recorded PID
    server.recover_orphaned(&previous_memos());

    assert_eq!(
        harness_.state.journal(),
        vec![
            "ping:http://localhost:5230/:2000".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
}

#[test]
fn recover_ping_true_passes_recorded_identity() {
    // GIVEN a leftover PID file holding a recorded process identity
    // whose server still responds
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    std::fs::write(&harness_.pid_file, "4242 1700000000").expect("pid file");
    let server = unbound(&harness_, true);

    // WHEN recovery runs THEN it pings, then terminates the recorded
    // identity
    server.recover_orphaned(&previous_memos());

    assert_eq!(
        harness_.state.journal(),
        vec![
            "ping:http://localhost:5230/:2000".to_string(),
            "terminate_pid:4242".to_string(),
        ]
    );
    assert_eq!(
        *harness_
            .state
            .terminated_identities
            .lock()
            .expect("terminated lock"),
        vec![spawned_identity(4242)]
    );
}
