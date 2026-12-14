//! Orphan recovery for the Managed Memos server.
//!
//! The recorded identity from the PID file is the primary signal:
//! a live process matching it is terminated without waiting for it
//! to answer a ping, so a hung orphan is still recovered. The ping
//! only arbitrates when the recorded process is gone or disputed:
//! a responder that is not ours is reported for a warning, and only
//! a verified orphan that survives termination blocks startup.

use super::{ManagedMemosServer, TerminationOutcome, pid_file::get_recorded_server};
use crate::paths::PathResolver;
use config::Memos;
use homedir::HomeDirExt;
use log::{debug, warn};
use std::path::{Path, PathBuf};
use tauri::async_runtime;
use url::Url;

/// Whether startup may spawn a new Managed Memos server after
/// orphan recovery.
///
/// `Blocked` is returned only on verified ownership: the live
/// process matched the recorded identity and was still running
/// after the termination wait. The caller gates `Blocked` on the
/// resolved server target — recovery runs before target resolution,
/// and a remote target never spawns a local server, so it must not
/// be blocked. On `Blocked` neither the PID file nor the
/// configuration has been touched.
///
/// `UnmanagedResponder` is returned when a Memos API answers on the
/// previous port but the recorded process is gone or not ours. The
/// caller gates it on the resolved target like `Blocked`, but
/// surfaces a non-blocking warning naming the previous and new ports
/// instead of aborting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Clear,
    Blocked {
        pid: u32,
        port: u16,
        executable: PathBuf,
    },
    UnmanagedResponder {
        port: u16,
    },
}

impl ManagedMemosServer {
    /// Recover from an unclean previous shutdown.
    ///
    /// Synchronous. Must be called before port resolution, with the
    /// previous run effective settings (including debug-only
    /// overrides), so the fallback probe targets the port the
    /// orphaned server actually holds. The PID file is deliberately
    /// left in place on every path; the next start overwrites it,
    /// and stop removes it unless the server survived termination.
    ///
    /// Termination is attempted first, on the recorded identity
    /// alone. The ping on the previous port only arbitrates when the
    /// recorded process is gone or did not match: a responding server
    /// there is reported as [`RecoveryOutcome::UnmanagedResponder`]
    /// and never blocks startup on its own.
    /// [`RecoveryOutcome::Blocked`] is returned only when a verified
    /// orphan survived termination; the caller owns gating both
    /// non-`Clear` outcomes on the resolved target, which is not known
    /// yet at this point in startup.
    ///
    /// NOTE: there's a serious bug that prevents the `ExitRequested`
    /// event from running on macOS when the app is closed via the
    /// dock context menu.
    /// See: <https://github.com/tauri-apps/tauri/issues/9198>
    ///
    /// This causes Memos to stay as an orphaned process, and it also
    /// makes the UI hang while Memospot tries to checkpoint a
    /// database locked by a process it no longer controls.
    pub fn recover_orphaned(&self, previous_memos: &Memos) -> RecoveryOutcome {
        let Some(record) = get_recorded_server(&self.inner.memospot_data) else {
            return RecoveryOutcome::Clear;
        };
        debug!("unclean shutdown detected");
        let identity = record.identity();
        let prev_port = record.port.or(previous_memos.port).unwrap_or_default();
        let expected_binary = record.executable.or(expected_binary_path(previous_memos));

        let ping_ = self.inner.ping.clone();
        let process_ = self.inner.process.clone();
        async_runtime::block_on(async move {
            match process_
                .terminate_pid(identity, expected_binary.as_deref())
                .await
            {
                TerminationOutcome::Exited => {
                    warn!("terminated orphaned Memos server (PID: {})", identity.pid);
                    // Give some time for the port to be released.
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    RecoveryOutcome::Clear
                }
                TerminationOutcome::NotRunning => {
                    let prev_url = format!("http://localhost:{prev_port}/");
                    if let Ok(prev_url) = Url::parse(&prev_url)
                        && ping_.ping(&prev_url, 2_000, "").await
                    {
                        warn!(
                            "recorded pid {} is not running, but a server responds at {prev_url}. \
                             Leaving it running…",
                            identity.pid
                        );
                        RecoveryOutcome::UnmanagedResponder { port: prev_port }
                    } else {
                        debug!(
                            "recorded pid {} is not running. No action taken.",
                            identity.pid
                        );
                        RecoveryOutcome::Clear
                    }
                }
                TerminationOutcome::TimedOut { executable } => RecoveryOutcome::Blocked {
                    pid: identity.pid,
                    port: prev_port,
                    executable: executable
                        .or(expected_binary)
                        .unwrap_or_else(|| PathBuf::from("memos")),
                },
                TerminationOutcome::Refused => {
                    // Ownership is disputed: the recorded PID belongs
                    // to another process, or its identity could not
                    // be read. The mismatch is logged and the process
                    // left running; a standalone server on the
                    // previous port with a dead recorded PID must
                    // not block startup.
                    let prev_url = format!("http://localhost:{prev_port}/");
                    if let Ok(prev_url) = Url::parse(&prev_url)
                        && ping_.ping(&prev_url, 2_000, "").await
                    {
                        warn!(
                            "a server responds at {prev_url} but the recorded pid {} \
                             does not match the recorded Memos server identity. \
                             Leaving it running…",
                            identity.pid
                        );
                        RecoveryOutcome::UnmanagedResponder { port: prev_port }
                    } else {
                        warn!(
                            "recorded pid {} does not match the recorded Memos server \
                             identity and nothing responds on port {prev_port}. \
                             No action taken.",
                            identity.pid
                        );
                        RecoveryOutcome::Clear
                    }
                }
            }
        })
    }
}

/// The Memos binary the previous run's settings configured, resolved
/// the same way startup locates it, or `None` when none was
/// configured. Legacy records without a recorded executable use it to
/// prove ownership of a process running from a custom `binary_path`.
fn expected_binary_path(previous_memos: &Memos) -> Option<PathBuf> {
    let binary_path = previous_memos.binary_path.as_deref()?.trim();
    if binary_path.is_empty() {
        return None;
    }
    match Path::new(binary_path).expand_home() {
        Ok(expanded) => match PathResolver::from_env().absolute(expanded) {
            Ok(absolute) => Some(absolute),
            Err(error) => {
                warn!("failed to resolve the previous Memos binary path: {error}");
                None
            }
        },
        Err(error) => {
            warn!("failed to expand the previous Memos binary path: {error}");
            None
        }
    }
}
