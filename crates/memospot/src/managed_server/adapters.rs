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
use log::warn;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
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

/// Recorded identity of a spawned process.
///
/// `start_time` is the process start time in seconds since the Unix
/// epoch, captured right after spawn. `None` marks a legacy record
/// (a PID file written before identities were recorded, or a capture
/// that found no process): termination then falls back to checking
/// that the live executable is the Memos server binary or the
/// expected binary supplied by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessIdentity {
    pub pid: u32,
    pub start_time: Option<u64>,
}

/// How a termination attempt ended.
///
/// Callers own the response to each outcome: logging, and — during
/// orphan recovery — whether startup may proceed. `TimedOut` is the
/// only outcome that proves a verified orphan is still running: it is
/// returned only after the live process matched the recorded identity
/// (by recorded start time, or by the legacy executable check) and
/// stayed alive past the bounded wait. `VerifiedOtherProcess` proves
/// the recorded PID now belongs to a different process, so no
/// recorded server is running there. `IdentityUnverifiable` proves
/// nothing about ownership: the live process identity could not be
/// inspected at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum TerminationOutcome {
    /// The process exited, or was already dead (including zombie).
    #[default]
    Exited,
    /// No process holds the recorded PID.
    NotRunning,
    /// The live process verifiably belongs to another process:
    /// its recorded start time differs, or its readable executable
    /// is neither the Memos binary nor the expected binary. Nothing
    /// was killed.
    VerifiedOtherProcess,
    /// The live process identity could not be inspected (system
    /// information unavailable, or a legacy record whose executable
    /// could not be read). Nothing was killed, and ownership stays
    /// unresolved.
    IdentityUnverifiable,
    /// A matching process was still alive when the wait timed out.
    /// Carries the live executable when it could be read.
    TimedOut { executable: Option<PathBuf> },
}

pub(crate) type TerminationFuture<'a> =
    Pin<Box<dyn Future<Output = TerminationOutcome> + Send + 'a>>;

/// Process operations the lifecycle depends on.
///
/// `kill_children` returning normally means the termination signal
/// and kill attempt have been dispatched to every child spawned by
/// this process; it returns those children's pids so a recorded
/// server that exits during the dispatch (and is therefore gone
/// when `terminate_pid` first polls) can still be attributed to
/// this stop instead of reading as already-not-running.
/// `terminate_pid` is the single explicit termination operation:
/// callers may rely on it ending the process when the live process
/// still matches the recorded identity and returning only after exit
/// or a bounded timeout with the outcome in [`TerminationOutcome`].
/// It never merely waits on a live process. The production adapter
/// sends the kill and polls for exit; the test fake records the call
/// and returns a configured outcome instead of touching a real
/// process. `expected_binary` is the Memos executable the recorded
/// process is expected to run; it only widens the legacy check for
/// records without a start time.
pub(crate) trait ProcessPort: Send + Sync {
    fn spawn(&self, spec: &SpawnSpec) -> Result<ProcessIdentity>;
    fn kill_children(&self) -> Vec<u32>;
    fn terminate_pid(
        &self,
        identity: ProcessIdentity,
        expected_binary: Option<&Path>,
    ) -> TerminationFuture<'_>;
    /// Live processes whose executable matches `expected`, using
    /// the same canonicalized, `(deleted)`-suffix-aware matching
    /// as termination. Used by journal recovery, where spawn may
    /// have preceded the PID record entirely. `None` means the
    /// process list could not be enumerated at all — callers must
    /// not read it as "no process found".
    fn find_by_executable(&self, expected: &Path) -> Option<Vec<ProcessIdentity>>;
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

pub(crate) type MigrationFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), crate::init::FatalMigrationError>> + Send + 'a>>;

/// Database preparation that must finish before the server spawns.
///
/// Runs inside `start`, while the lifecycle is in its starting state, so
/// a concurrent stop waits for migration to finish instead of exiting
/// mid-migration. The production adapter delegates to
/// [`migrate_database`], which keeps today's split at a typed seam:
/// connect, post-migration close, and backup-directory failures are
/// fatal and return [`crate::init::FatalMigrationError`] (the pending-
/// check close stays best-effort inside), while a failed migration run
/// only warns and returns normally, after which `start` still spawns.
/// The cold caller maps a fatal error back to the historical panic
/// dialog; hot callers receive the typed error instead of a panic.
pub(crate) trait MigrationPort: Send + Sync {
    fn migrate<'a>(
        &'a self,
        config: &'a Config,
        paths: &'a RuntimePaths,
    ) -> MigrationFuture<'a>;
}

pub(crate) struct ProductionMigrationPort;

impl MigrationPort for ProductionMigrationPort {
    fn migrate<'a>(
        &'a self,
        config: &'a Config,
        paths: &'a RuntimePaths,
    ) -> MigrationFuture<'a> {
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

    fn kill_children(&self) -> Vec<u32> {
        sidecar::kill_children()
    }

    fn terminate_pid(
        &self,
        identity: ProcessIdentity,
        expected_binary: Option<&Path>,
    ) -> TerminationFuture<'_> {
        let expected_binary_ = expected_binary.map(Path::to_path_buf);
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
                    // Ownership cannot be inspected, let alone
                    // verified; the caller only sees the refusal, so
                    // the cause is logged here.
                    warn!(
                        "unable to initialize system information: {e}. \
                         Unable to terminate pid {pid}"
                    );
                    return TerminationOutcome::IdentityUnverifiable;
                }
            };
            let mut kill_sent = false;
            let mut kill_failure_warned = false;
            let mut matched_executable: Option<PathBuf> = None;
            let mut interval = tokio::time::interval(Duration::from_millis(50));
            loop {
                interval.tick().await;
                sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                match sys.process(pid) {
                    None => {
                        return if kill_sent {
                            TerminationOutcome::Exited
                        } else {
                            TerminationOutcome::NotRunning
                        };
                    }
                    Some(process) => match process.status() {
                        ProcessStatus::Zombie | ProcessStatus::Dead => {
                            return TerminationOutcome::Exited;
                        }
                        _ => match process_matches(
                            process,
                            &identity,
                            expected_binary_.as_deref(),
                        ) {
                            // A mismatch after a sent kill means the
                            // recorded process exited and its PID was
                            // recycled mid-poll; before any kill it
                            // means the live process is not ours.
                            ProcessMatch::VerifiedMismatch => {
                                return if kill_sent {
                                    TerminationOutcome::Exited
                                } else {
                                    TerminationOutcome::VerifiedOtherProcess
                                };
                            }
                            ProcessMatch::Unverifiable => {
                                return if kill_sent {
                                    TerminationOutcome::Exited
                                } else {
                                    TerminationOutcome::IdentityUnverifiable
                                };
                            }
                            ProcessMatch::Matched => {
                                matched_executable =
                                    process.exe().map(Path::to_path_buf).or(matched_executable);
                                if !kill_sent {
                                    if process.kill() {
                                        kill_sent = true;
                                    } else if !kill_failure_warned {
                                        kill_failure_warned = true;
                                        warn!("unable to kill pid {pid}");
                                    }
                                }
                            }
                        },
                    },
                }
                // The timeout is judged only after a fresh snapshot:
                // a process that exited during the last poll interval
                // is reported as exited above, never as timed out.
                if time_start.elapsed() > timeout {
                    return TerminationOutcome::TimedOut {
                        executable: matched_executable,
                    };
                }
            }
        })
    }

    fn find_by_executable(&self, expected: &Path) -> Option<Vec<ProcessIdentity>> {
        let Ok(mut sys) = System::new() else {
            return None;
        };
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        Some(
            sys.processes()
                .values()
                .filter_map(|process| {
                    let exe = process.exe()?;
                    executable_matches_expected(exe, expected).then_some(process)
                })
                .map(|process| ProcessIdentity {
                    pid: process.pid().as_u32(),
                    start_time: Some(process.start_time()).filter(|start_time| *start_time > 0),
                })
                .collect(),
        )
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

/// How a live process compares to a recorded identity.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProcessMatch {
    /// The live process is the recorded process.
    Matched,
    /// The live process is verifiably a different process: a
    /// recorded start time differs, or a readable executable is
    /// neither the Memos binary nor the expected binary.
    VerifiedMismatch,
    /// Ownership could not be inspected: a legacy record whose
    /// live executable could not be read.
    Unverifiable,
}

/// Whether a live process is the process a recorded identity refers
/// to. With a recorded start time, the live start time must match
/// exactly. Without one (legacy PID file), the live executable must
/// be the Memos server binary or match the expected binary from the
/// previous run's settings, which covers custom `binary_path` names;
/// an unreadable executable is unverifiable rather than a mismatch.
fn process_matches(
    process: &sysinfo::Process,
    identity: &ProcessIdentity,
    expected_binary: Option<&Path>,
) -> ProcessMatch {
    match identity.start_time {
        Some(start_time) => {
            // A live start time of 0 is sysinfo's "unknown" (see
            // `capture_start_time`): unverifiable, not a mismatch.
            if process.start_time() == start_time {
                ProcessMatch::Matched
            } else if process.start_time() == 0 {
                ProcessMatch::Unverifiable
            } else {
                ProcessMatch::VerifiedMismatch
            }
        }
        None => match process.exe() {
            None => ProcessMatch::Unverifiable,
            Some(exe) => {
                if is_memos_executable(exe)
                    || expected_binary
                        .is_some_and(|expected| executable_matches_expected(exe, expected))
                {
                    ProcessMatch::Matched
                } else {
                    ProcessMatch::VerifiedMismatch
                }
            }
        },
    }
}

/// Whether a live executable is the expected binary: the same
/// path, or the same file after resolving links. A binary that was
/// replaced on disk reports a ` (deleted)` suffix on Linux, which
/// is stripped before comparing. The file name alone never proves
/// ownership: another directory may hold an unrelated binary that
/// happens to share the configured name.
fn executable_matches_expected(exe: &Path, expected: &Path) -> bool {
    let exe = exe
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(" (deleted)"))
        .map(|stripped| exe.with_file_name(stripped))
        .unwrap_or_else(|| exe.to_path_buf());
    if exe == expected {
        return true;
    }
    match (std::fs::canonicalize(&exe), std::fs::canonicalize(expected)) {
        (Ok(exe), Ok(expected)) => exe == expected,
        _ => false,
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
mod tests;
