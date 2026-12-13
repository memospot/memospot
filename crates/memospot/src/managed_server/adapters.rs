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
/// the production process adapter; only the PID crosses this seam.
pub(crate) struct SpawnSpec {
    pub program: String,
    pub envs: HashMap<String, String>,
    pub cwd: PathBuf,
    pub stream_logs: bool,
}

pub(crate) type PortFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Process operations the lifecycle depends on.
///
/// `terminate_pid` is the single explicit termination operation:
/// callers may rely on it ending the process when it is still running
/// and returning only after exit or a bounded timeout, after which
/// production warns and returns anyway. It never merely waits on a
/// live process. The production adapter sends the kill and polls for
/// exit; the test fake records the call instead of touching a real
/// process.
pub(crate) trait ProcessPort: Send + Sync {
    fn spawn(&self, spec: &SpawnSpec) -> Result<u32>;
    fn kill_children(&self);
    fn terminate_pid(&self, pid: u32) -> PortFuture<'_>;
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
    fn spawn(&self, spec: &SpawnSpec) -> Result<u32> {
        let (events, child) = sidecar::Command::new(&spec.program)
            .envs(spec.envs.clone())
            .current_dir(spec.cwd.clone())
            .spawn()?;
        if spec.stream_logs {
            async_runtime::spawn(memos_log::log_events(events));
        }
        Ok(child.pid())
    }

    fn kill_children(&self) {
        sidecar::kill_children();
    }

    fn terminate_pid(&self, pid: u32) -> PortFuture<'_> {
        Box::pin(async move {
            let pid = Pid::from_u32(pid);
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
    use super::{ProcessPort, ProductionProcessPort};
    use std::time::Duration;

    #[tokio::test]
    async fn terminate_pid_returns_promptly_for_missing_pid() {
        // GIVEN a PID that is not running
        // WHEN termination runs THEN it returns instead of timing out
        tokio::time::timeout(
            Duration::from_secs(2),
            ProductionProcessPort.terminate_pid(u32::MAX - 1),
        )
        .await
        .expect("missing PID should return promptly");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_pid_kills_live_process() {
        // GIVEN a live child process
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();

        // WHEN termination runs THEN the child is killed, not merely waited on
        let termination = tokio::time::timeout(
            Duration::from_secs(5),
            ProductionProcessPort.terminate_pid(pid),
        )
        .await;
        assert!(
            child.try_wait().expect("poll sleep").is_some(),
            "termination must return only after the child has exited"
        );
        let exited = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match child.try_wait().expect("poll sleep") {
                    Some(status) => break status,
                    None => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        })
        .await;
        let _ = child.kill();
        let status = exited.expect("sleep should exit promptly after termination");
        termination.expect("termination should finish well before the timeout");
        assert!(!status.success(), "sleep should have been killed: {status}");
    }
}
