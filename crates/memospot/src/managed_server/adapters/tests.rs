#[cfg(unix)]
use super::capture_start_time;
use super::{ProcessIdentity, ProcessPort, ProductionProcessPort, TerminationOutcome};
use std::time::Duration;

fn missing_identity() -> ProcessIdentity {
    ProcessIdentity {
        pid: u32::MAX - 1,
        start_time: Some(1),
    }
}

#[tokio::test]
async fn terminate_pid_returns_promptly_for_missing_pid() {
    // GIVEN a PID that is not running
    // WHEN termination runs THEN it reports not running instead
    // of timing out
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(missing_identity(), None),
    )
    .await
    .expect("missing PID should return promptly");
    assert_eq!(outcome, TerminationOutcome::NotRunning);
}

#[cfg(unix)]
fn spawn_sleep() -> std::process::Child {
    std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn sleep")
}

#[cfg(unix)]
async fn assert_killed(child: &mut std::process::Child) {
    let exited = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match child.try_wait().expect("poll child") {
                Some(status) => break status,
                None => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await;
    let _ = child.kill();
    let _ = child.wait();
    let status = exited.expect("child should exit promptly after termination");
    assert!(!status.success(), "child should have been killed: {status}");
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_kills_live_process_with_matching_identity() {
    // GIVEN a live child process and its recorded identity
    let mut child = spawn_sleep();
    let pid = child.id();
    let identity = ProcessIdentity {
        pid,
        start_time: capture_start_time(pid),
    };

    // WHEN termination runs THEN the child is killed, not merely waited on
    let termination = tokio::time::timeout(
        Duration::from_secs(5),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let exited_on_return = child.try_wait().expect("poll sleep").is_some();
    assert_killed(&mut child).await;
    assert_eq!(
        termination.expect("termination should finish well before the timeout"),
        TerminationOutcome::Exited
    );
    assert!(
        exited_on_return,
        "termination must return only after the child has exited"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_skips_process_with_different_identity() {
    // GIVEN a live child process whose recorded start time is
    // not its own, as after its PID was recycled
    let mut child = spawn_sleep();
    let pid = child.id();
    let start_time = capture_start_time(pid).unwrap_or_default();
    let identity = ProcessIdentity {
        pid,
        start_time: Some(start_time + 3600),
    };

    // WHEN termination runs THEN it returns promptly and the
    // unrelated process is left running
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let still_running = child.try_wait().expect("poll sleep").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        result.expect("mismatched identity should return promptly"),
        TerminationOutcome::VerifiedOtherProcess
    );
    assert!(still_running, "unrelated process must not be killed");
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_skips_unrelated_process() {
    // GIVEN a live unrelated child process and a legacy
    // identity carrying no start time
    let mut child = spawn_sleep();
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN it returns promptly and the
    // unrelated process is left running
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let still_running = child.try_wait().expect("poll sleep").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        result.expect("legacy identity should return promptly"),
        TerminationOutcome::VerifiedOtherProcess
    );
    assert!(still_running, "unrelated process must not be killed");
}

/// Spawn `sleep` from a copy named `file_name` inside a fresh
/// tempdir, so the child's executable carries that name.
#[cfg(unix)]
fn spawn_named_sleep(file_name: &str) -> (tempfile::TempDir, std::process::Child) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let named = dir.path().join(file_name);
    let sleep_path = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("sleep"))
        .find(|path| path.exists())
        .expect("sleep binary on PATH");
    std::fs::copy(&sleep_path, &named).expect("copy sleep under test name");
    // A just-copied executable can transiently fail to exec
    // (ETXTBSY) under parallel load; retry briefly.
    let mut child = None;
    let mut last_error = None;
    for _ in 0..10 {
        match std::process::Command::new(&named).arg("60").spawn() {
            Ok(spawned) => {
                child = Some(spawned);
                break;
            }
            Err(error) => {
                last_error = Some(error);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let child = child
        .unwrap_or_else(|| panic!("spawn named sleep {}: {last_error:?}", named.display()));
    (dir, child)
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_kills_memos_named_process() {
    // GIVEN a live process running from an executable named
    // `memos`, and a legacy identity carrying no start time
    let (_dir, mut child) = spawn_named_sleep("memos");
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN the child is killed
    let termination = tokio::time::timeout(
        Duration::from_secs(5),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let exited_on_return = child.try_wait().expect("poll child").is_some();
    assert_killed(&mut child).await;
    assert_eq!(
        termination.expect("termination should finish well before the timeout"),
        TerminationOutcome::Exited
    );
    assert!(
        exited_on_return,
        "termination must return only after the child has exited"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_kills_triple_named_process() {
    // GIVEN a live process running from an executable named
    // `memos-<target-triple>`, and a legacy identity carrying
    // no start time
    let Some(triple) = option_env!("TARGET_TRIPLE") else {
        return;
    };
    let (_dir, mut child) = spawn_named_sleep(&format!("memos-{triple}"));
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN the child is killed
    let termination = tokio::time::timeout(
        Duration::from_secs(5),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let exited_on_return = child.try_wait().expect("poll child").is_some();
    assert_killed(&mut child).await;
    assert_eq!(
        termination.expect("termination should finish well before the timeout"),
        TerminationOutcome::Exited
    );
    assert!(
        exited_on_return,
        "termination must return only after the child has exited"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_skips_other_memos_prefixed_process() {
    // GIVEN a live process running from an executable named
    // `memos-backup`, and a legacy identity carrying no start time
    let (_dir, mut child) = spawn_named_sleep("memos-backup");
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN it returns promptly and the
    // unrelated process is left running
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(identity, None),
    )
    .await;
    let still_running = child.try_wait().expect("poll child").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        result.expect("legacy identity should return promptly"),
        TerminationOutcome::VerifiedOtherProcess
    );
    assert!(still_running, "unrelated process must not be killed");
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_kills_expected_binary_process() {
    // GIVEN a live process running from a custom-named executable
    // that the previous run's settings name as the Memos binary,
    // and a legacy identity carrying no start time
    let (dir, mut child) = spawn_named_sleep("custom-memos-server");
    let expected = dir.path().join("custom-memos-server");
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs with that expected binary THEN the
    // child is killed
    let termination = tokio::time::timeout(
        Duration::from_secs(5),
        ProductionProcessPort.terminate_pid(identity, Some(&expected)),
    )
    .await;
    let exited_on_return = child.try_wait().expect("poll child").is_some();
    assert_killed(&mut child).await;
    assert_eq!(
        termination.expect("termination should finish well before the timeout"),
        TerminationOutcome::Exited
    );
    assert!(
        exited_on_return,
        "termination must return only after the child has exited"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_skips_same_named_process_elsewhere() {
    // GIVEN a live process whose executable shares the expected
    // binary's file name but lives in a different directory, and
    // a legacy identity carrying no start time
    let (_dir, mut child) = spawn_named_sleep("custom-memos-server");
    let other_dir = tempfile::TempDir::new().expect("tempdir");
    let expected = other_dir.path().join("custom-memos-server");
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN it refuses: the name alone does
    // not prove the process is the configured binary
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(identity, Some(&expected)),
    )
    .await;
    let still_running = child.try_wait().expect("poll sleep").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        result.expect("legacy identity should return promptly"),
        TerminationOutcome::VerifiedOtherProcess
    );
    assert!(still_running, "unrelated process must not be killed");
}

#[cfg(unix)]
#[tokio::test]
async fn terminate_pid_without_recorded_identity_skips_process_outside_expected_binary() {
    // GIVEN a live process running from a custom-named executable
    // that matches neither the Memos name nor the expected binary
    // from the previous run's settings, and a legacy identity
    let (dir, mut child) = spawn_named_sleep("custom-memos-server");
    let expected = dir.path().join("other-server");
    let identity = ProcessIdentity {
        pid: child.id(),
        start_time: None,
    };

    // WHEN termination runs THEN it refuses and the process is
    // left running
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        ProductionProcessPort.terminate_pid(identity, Some(&expected)),
    )
    .await;
    let still_running = child.try_wait().expect("poll sleep").is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        result.expect("legacy identity should return promptly"),
        TerminationOutcome::VerifiedOtherProcess
    );
    assert!(still_running, "unrelated process must not be killed");
}
