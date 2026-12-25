// Tests for the command functions.
use crate::*;
use memospot_build_internals::find_workspace_root;

const TIMEOUT_MS: u128 = 5_000;

#[test]
fn test_cmd_output() {
    // GIVEN the workspace Cargo.toml
    // WHEN it is catted through the sidecar command
    // THEN stdout contains its package marker and it terminates
    // with a zero exit code
    let ws_root = find_workspace_root().expect("failed to find workspace root");
    let cargo_toml = ws_root.join("Cargo.toml");

    block_on(async move {
        let mut time_start = tokio::time::Instant::now();

        let mut terminated = false;
        let mut matched = false;

        'outer: for _ in 1..5 {
            #[cfg(windows)]
            let cmd = Command::new("powershell").args([
                "-Command",
                "Get-Content",
                &cargo_toml.to_string_lossy(),
            ]);
            #[cfg(not(windows))]
            let cmd = Command::new("cat").args([cargo_toml.to_string_lossy()]);

            let (mut rx, _) = cmd.spawn().expect("failed to spawn command");
            while let Some(event) = rx.recv().await {
                if time_start.elapsed().as_millis() > TIMEOUT_MS {
                    kill_children();
                    time_start = tokio::time::Instant::now();
                    continue 'outer;
                }
                match event {
                    CommandEvent::Terminated(payload) => {
                        terminated = payload.code.map(|c| c == 0).unwrap_or(true);
                        if matched {
                            break 'outer;
                        }
                    }
                    CommandEvent::Stdout(line) => {
                        if !matched && line.contains(r#"package"#) {
                            matched = true;
                            if terminated {
                                break 'outer;
                            }
                        }
                    }
                    _ => {
                        eprintln!("unexpected event: {:?}", event);
                    }
                }
            }
        }
        assert!(terminated, "expected Terminated event with zero exit code");
        assert!(matched, "expected stdout containing 'package'");
    });
}

#[test]
fn test_cmd_fail() {
    // GIVEN a nonexistent file to cat through the sidecar command
    // WHEN it runs THEN stderr names the file and it terminates
    // with a non-zero exit code
    block_on(async move {
        let mut time_start = tokio::time::Instant::now();
        let mut terminated = false;
        let mut matched = false;

        'outer: for _ in 1..5 {
            #[cfg(not(windows))]
            let cmd = Command::new("cat").args(["__non_existent_file__"]);

            #[cfg(windows)]
            let cmd = Command::new("powershell").args([
                "-Command",
                "Get-Content",
                "__non_existent_file__",
            ]);

            let (mut rx, _) = cmd.spawn().unwrap();

            while let Some(event) = rx.recv().await {
                if time_start.elapsed().as_millis() > TIMEOUT_MS {
                    kill_children();
                    time_start = tokio::time::Instant::now();
                    continue 'outer;
                }
                match event {
                    CommandEvent::Terminated(payload) => {
                        terminated = payload.code.map(|c| c != 0).unwrap_or(true);
                        if matched {
                            break 'outer;
                        }

                        break;
                    }
                    CommandEvent::Stderr(line) => {
                        if !matched && line.contains(r#"__non_existent_file__"#) {
                            matched = true;
                            if terminated {
                                break 'outer;
                            }
                        }
                    }
                    _ => {
                        eprintln!("unexpected event: {:?}", event);
                    }
                }
            }
        }
        assert!(
            terminated,
            "expected Terminated event with non-zero exit code"
        );
        assert!(
            matched,
            "expected stderr containing '__non_existent_file__'"
        );
    });
}
