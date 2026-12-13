//! Ports and production adapters behind the lifecycle seam.
//!
//! The lifecycle implementation depends only on these traits. Each
//! port has exactly two adapters — production here, in-memory fake
//! in tests — so every seam is real. PID file, checkpoint, and cwd
//! probing deliberately have no port; tests substitute real temp
//! paths instead.

use crate::init::migrate_database;
use crate::memos_api::ping_api;
use crate::memos_log;
use crate::runtime_config::RuntimePaths;
use anyhow::Result;
use config::Config;
use log::{debug, warn};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;
use sysinfo::{Pid, ProcessStatus, System};
use tauri::async_runtime;
use url::Url;

/// Everything a spawn attempt needs, and nothing else.
///
/// The events channel and child handle from the sidecar stay inside
/// the production process adapter; only the recorded process
/// identity crosses this seam.
pub(crate) struct SpawnSpec {
    pub program: String,
    pub envs: HashMap<String, String>,
    pub cwd: PathBuf,
    pub stream_logs: bool,
}

pub(crate) type PortFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Recorded identity of a spawned process.
///
/// `start_time` is the process start time in seconds since the Unix
/// epoch, captured right after spawn. `None` marks a legacy record
/// (a PID file written before identities were recorded, or a capture
/// that found no process): termination then falls back to checking
/// that the live executable is the Memos server binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: u32,
    pub start_time: Option<u64>,
}

/// Process operations the lifecycle depends on.
///
/// `terminate_pid` is the single explicit termination operation:
/// callers may rely on it ending the process when the live process
/// still matches the recorded identity and returning only after exit
/// or a bounded timeout, after which production warns and returns
/// anyway. When the live process does not match the recorded
/// identity — the recorded PID was recycled by another process — it
/// warns and returns without killing. It never merely waits on a
/// live process. The production adapter sends the kill and polls for
/// exit; the test fake records the call instead of touching a real
/// process.
pub(crate) trait ProcessPort: Send + Sync {
    fn spawn(&self, spec: &SpawnSpec) -> Result<ProcessIdentity>;
    fn kill_children(&self);
    fn terminate_pid(&self, identity: ProcessIdentity) -> PortFuture<'_>;
}

/// Reachability probe for orphan recovery.
///
/// The production adapter delegates to [`ping_api`]; readiness probing
/// (`wait_api_ready` and the loader gate) stays outside this module.
pub(crate) trait PingPort: Send + Sync {
    fn ping<'a>(
        &'a self,
        url: &'a Url,
        timeout_millis: u64,
        user_agent: &'a str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

/// Database preparation that must finish before the server spawns.
///
/// Runs inside `start`, while the lifecycle is in its starting state, so
/// a concurrent stop waits for migration to finish instead of exiting
/// mid-migration. The production adapter delegates to
/// [`migrate_database`], which never returns an error: fatal failures
/// panic via setup dialogs (connect and the post-migration close; the
/// pending-check close is best-effort), matching prior behavior, while
/// a failed migration run only warns and returns normally, after which
/// `start` still spawns. A panic unwinds `start`,
/// whose starting guard releases the claim so stop can proceed.
pub(crate) trait MigrationPort: Send + Sync {
    fn migrate<'a>(&'a self, config: &'a Config, paths: &'a RuntimePaths) -> PortFuture<'a>;
}

pub(crate) struct ProductionMigrationPort;

impl MigrationPort for ProductionMigrationPort {
    fn migrate<'a>(&'a self, config: &'a Config, paths: &'a RuntimePaths) -> PortFuture<'a> {
        Box::pin(async move { migrate_database(config, paths).await })
    }
}

pub(crate) struct ProductionProcessPort;

impl ProcessPort for ProductionProcessPort {
    fn spawn(&self, spec: &SpawnSpec) -> Result<ProcessIdentity> {
        let (events, child) = sidecar::Command::new(&spec.program)
            .envs(spec.envs.clone())
            .current_dir(spec.cwd.clone())
            .spawn()?;
        if spec.stream_logs {
            async_runtime::spawn(memos_log::log_events(events));
        }
        let pid = child.pid();
        let start_time = capture_start_time(pid);
        if start_time.is_none() {
            warn!(
                "spawned pid {pid} but could not record its start time; \
                 termination will fall back to the executable name check"
            );
        }
        Ok(ProcessIdentity { pid, start_time })
    }

    fn kill_children(&self) {
        sidecar::kill_children();
    }

    fn terminate_pid(&self, identity: ProcessIdentity) -> PortFuture<'_> {
        Box::pin(async move {
            let pid = Pid::from_u32(identity.pid);
            let timeout = Duration::from_secs(5);
            let time_start = tokio::time::Instant::now();
            // Refresh one snapshot per tick instead of re-reading the
            // whole system, and send the kill without `kill_and_wait`:
            // that can loop forever on an unkillable process and would
            // defeat the timeout. Polling decides termination; a
            // failed kill is retried on the next tick.
            let mut sys = match System::new() {
                Ok(sys) => sys,
                Err(e) => {
                    warn!(
                        "unable to initialize system information: {e}. Unable to terminate pid {pid}"
                    );
                    return;
                }
            };
            let mut kill_sent = false;
            let mut kill_failure_warned = false;
            let mut interval = tokio::time::interval(Duration::from_millis(50));
            loop {
                interval.tick().await;
                if time_start.elapsed() > timeout {
                    warn!("timed out after {timeout:?} terminating pid {pid}");
                    break;
                }

                sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                match sys.process(pid) {
                    None => {
                        if kill_sent {
                            let elapsed = time_start.elapsed().as_millis();
                            warn!("terminated pid {pid} after {elapsed} ms");
                        } else {
                            debug!("pid {pid} is not running anymore");
                        }
                        break;
                    }
                    Some(process) => match process.status() {
                        ProcessStatus::Zombie | ProcessStatus::Dead => {
                            if kill_sent {
                                let elapsed = time_start.elapsed().as_millis();
                                warn!("terminated pid {pid} after {elapsed} ms");
                            }
                            break;
                        }
                        _ if !process_matches(process, &identity) => {
                            if kill_sent {
                                let elapsed = time_start.elapsed().as_millis();
                                warn!("terminated pid {pid} after {elapsed} ms");
                            } else {
                                warn!(
                                    "refusing to terminate pid {pid}: process does \
                                     not match the recorded Memos server identity"
                                );
                            }
                            break;
                        }
                        _ if !kill_sent => {
                            if process.kill() {
                                kill_sent = true;
                            } else if !kill_failure_warned {
                                kill_failure_warned = true;
                                warn!("unable to kill pid {pid}");
                            }
                        }
                        _ => {}
                    },
                }
            }
        })
    }
}

/// Read the start time of a live process, or `None` when it cannot
/// be read (process already gone, or the platform withheld it).
/// Zero is never a real start time, so it reads as unknown.
fn capture_start_time(pid: u32) -> Option<u64> {
    let mut sys = System::new().ok()?;
    let pid = Pid::from_u32(pid);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    sys.process(pid)
        .map(|process| process.start_time())
        .filter(|start_time| *start_time > 0)
}

/// Whether a live process is the process a recorded identity refers
/// to. With a recorded start time, the live start time must match
/// exactly. Without one (legacy PID file), the live executable must
/// be the Memos server binary; an unreadable executable never
/// matches.
fn process_matches(process: &sysinfo::Process, identity: &ProcessIdentity) -> bool {
    match identity.start_time {
        Some(start_time) => process.start_time() == start_time,
        None => process.exe().is_some_and(is_memos_executable),
    }
}

/// Whether an executable path carries the Memos server binary
/// name: `memos`, or `memos-<target-triple>` as used by debug
/// builds, with an optional `.exe` suffix. Case-insensitive
/// because Windows file names are.
fn is_memos_executable(exe: &std::path::Path) -> bool {
    let Some(file_name) = exe.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let file_name = file_name
        .strip_suffix(" (deleted)")
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    let stem = file_name.strip_suffix(".exe").unwrap_or(&file_name);
    stem == "memos"
        || option_env!("TARGET_TRIPLE")
            .is_some_and(|triple| stem.eq_ignore_ascii_case(&format!("memos-{triple}")))
}

pub(crate) struct ProductionPingPort;

impl PingPort for ProductionPingPort {
    fn ping<'a>(
        &'a self,
        url: &'a Url,
        timeout_millis: u64,
        user_agent: &'a str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move { ping_api(url, timeout_millis, user_agent).await })
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessIdentity, ProcessPort, ProductionProcessPort, capture_start_time};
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
        // WHEN termination runs THEN it returns instead of timing out
        tokio::time::timeout(
            Duration::from_secs(2),
            ProductionProcessPort.terminate_pid(missing_identity()),
        )
        .await
        .expect("missing PID should return promptly");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let exited_on_return = child.try_wait().expect("poll sleep").is_some();
        assert_killed(&mut child).await;
        termination.expect("termination should finish well before the timeout");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let still_running = child.try_wait().expect("poll sleep").is_none();
        let _ = child.kill();
        let _ = child.wait();
        result.expect("mismatched identity should return promptly");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let still_running = child.try_wait().expect("poll sleep").is_none();
        let _ = child.kill();
        let _ = child.wait();
        result.expect("legacy identity should return promptly");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let exited_on_return = child.try_wait().expect("poll child").is_some();
        assert_killed(&mut child).await;
        termination.expect("termination should finish well before the timeout");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let exited_on_return = child.try_wait().expect("poll child").is_some();
        assert_killed(&mut child).await;
        termination.expect("termination should finish well before the timeout");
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
            ProductionProcessPort.terminate_pid(identity),
        )
        .await;
        let still_running = child.try_wait().expect("poll child").is_none();
        let _ = child.kill();
        let _ = child.wait();
        result.expect("legacy identity should return promptly");
        assert!(still_running, "unrelated process must not be killed");
    }
}
