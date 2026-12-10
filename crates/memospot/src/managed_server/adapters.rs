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
pub(crate) trait ProcessPort: Send + Sync {
    fn spawn(&self, spec: &SpawnSpec) -> Result<u32>;
    fn kill_children(&self);
    fn kill_pid(&self, pid: u32) -> PortFuture<'_>;
    fn wait_pid_exit(&self, pid: u32) -> PortFuture<'_>;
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

    fn kill_pid(&self, pid: u32) -> PortFuture<'_> {
        Box::pin(async move {
            let time_start = tokio::time::Instant::now();
            let timeout = Duration::from_secs(5);
            let sys = match System::new_all() {
                Ok(sys) => sys,
                Err(e) => {
                    warn!(
                        "unable to initialize system information: {e}. Unable to kill pid {pid}"
                    );
                    return;
                }
            };
            let mut interval = tokio::time::interval(Duration::from_millis(50));
            loop {
                interval.tick().await;
                if time_start.elapsed() > timeout {
                    warn!("timed out after {timeout:?} seconds");
                    break;
                }

                if let Some(process) = sys.process(Pid::from(pid as usize)) {
                    if let Err(e) = process.kill_and_wait() {
                        warn!("unable to kill pid {pid}: {e:?}")
                    } else {
                        let elapsed = time_start.elapsed().as_millis();
                        warn!("killed pid {pid} after {elapsed} ms");
                        break;
                    }
                } else {
                    // The recorded PID is already gone; nothing to kill.
                    debug!("pid {pid} is not running anymore");
                    break;
                }
            }
        })
    }

    fn wait_pid_exit(&self, pid: u32) -> PortFuture<'_> {
        Box::pin(async move {
            let pid = Pid::from_u32(pid);

            let time_start = tokio::time::Instant::now();
            let mut interval = tokio::time::interval(Duration::from_millis(50));
            loop {
                interval.tick().await;
                if time_start.elapsed() > Duration::from_secs(5) {
                    warn!("timed out after 5 seconds waiting for pid {pid} to exit");
                    break;
                }

                let sys = match System::new_all() {
                    Ok(sys) => sys,
                    Err(e) => {
                        warn!(
                            "unable to initialize system information: {e}. Unable to check pid {pid}"
                        );
                        break;
                    }
                };
                if let Some(proc) = sys.process(pid) {
                    match proc.status() {
                        ProcessStatus::Run => {
                            proc.kill_and_wait().ok();
                        }
                        ProcessStatus::Sleep => {
                            proc.kill_and_wait().ok();
                        }
                        _ => {
                            break;
                        }
                    }
                } else {
                    debug!("pid {pid} is not running anymore");
                    break;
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
