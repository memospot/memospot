//! Backend-owned backup-manager session state.
//!
//! One session per `AppState`, behind `Arc` + `Notify`: the
//! operation task owns mutations, commands read snapshots, and
//! the backup-manager window reattaches by polling plus
//! `backup-manager-state` events. Cancellation is a per-session
//! flag paired with the change notification — waiters register
//! before checking, so a racing cancel or shutdown signal can
//! never be lost (the updater session pattern).

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use ts_rs::TS;

/// Which backup operation the session currently runs.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManagerOperationKind {
    Create,
    RestorePaired,
    RestoreDatabase,
    Verify,
    Delete,
}

/// Session phase, in funnel order plus terminal outcomes.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManagerOperationPhase {
    Idle,
    Stopping,
    Creating,
    Restoring,
    Starting,
    Verifying,
    Deleting,
    Succeeded,
    RolledBack,
    Failed,
    Cancelled,
    Critical,
}

impl ManagerOperationPhase {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::RolledBack
                | Self::Failed
                | Self::Cancelled
                | Self::Critical
                | Self::Idle
        )
    }

    pub(crate) fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

/// Per-entry verification outcome carried in the snapshot.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationSnapshot {
    pub backup_id: String,
    pub ok: bool,
    pub detail: String,
}

/// Point-in-time session snapshot: the `get_backup_manager_state`
/// active-operation payload and the `backup-manager-state`
/// event payload are this same shape. `revision` increases on
/// every mutation so a poll can never regress past an event.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManagerSessionState {
    pub revision: u64,
    /// Generation of the current/last operation, incremented by
    /// every `begin`. Event watchers key their terminal-break on
    /// this identity, never on revision ordering alone.
    pub operation_id: u64,
    pub phase: ManagerOperationPhase,
    pub kind: Option<ManagerOperationKind>,
    pub error: Option<String>,
    pub log_lines: Vec<String>,
    pub result_version: Option<String>,
    pub result_backup_id: Option<String>,
    pub safety_backup_id: Option<String>,
    pub verification: Option<VerificationSnapshot>,
}

impl Default for BackupManagerSessionState {
    fn default() -> Self {
        Self {
            revision: 0,
            operation_id: 0,
            phase: ManagerOperationPhase::Idle,
            kind: None,
            error: None,
            log_lines: Vec::new(),
            result_version: None,
            result_backup_id: None,
            safety_backup_id: None,
            verification: None,
        }
    }
}

const MAX_LOG_LINES: usize = 50;

struct SessionInner {
    state: Mutex<BackupManagerSessionState>,
    changed: Notify,
    cancel: Arc<AtomicBool>,
}

/// The single backup-manager session owned by `AppState`.
/// Clones alias the same session, mirroring the updater
/// session.
#[derive(Clone)]
pub(crate) struct BackupManagerSession {
    inner: Arc<SessionInner>,
}

impl Default for BackupManagerSession {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::whole_server::OperationSession for BackupManagerSession {
    fn is_cancelled(&self) -> bool {
        BackupManagerSession::is_cancelled(self)
    }

    fn log(&self, line: String) {
        BackupManagerSession::log(self, line);
    }

    fn set_leg_phase(&self, phase: crate::whole_server::LegPhase) {
        self.set_phase(match phase {
            crate::whole_server::LegPhase::Stopping => ManagerOperationPhase::Stopping,
            crate::whole_server::LegPhase::BackingUp => ManagerOperationPhase::Creating,
            crate::whole_server::LegPhase::RollingBack => ManagerOperationPhase::Restoring,
            crate::whole_server::LegPhase::Starting => ManagerOperationPhase::Starting,
            crate::whole_server::LegPhase::HealthChecking => ManagerOperationPhase::Starting,
        });
    }
}

impl BackupManagerSession {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(SessionInner {
                state: Mutex::new(BackupManagerSessionState::default()),
                changed: Notify::new(),
                cancel: Arc::new(AtomicBool::new(false)),
            }),
        }
    }

    /// Current snapshot.
    pub(crate) fn snapshot(&self) -> BackupManagerSessionState {
        self.inner
            .state
            .lock()
            .expect("session lock poisoned")
            .clone()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.inner.cancel.load(Ordering::SeqCst)
    }

    /// Signal cancellation and wake every waiter. Idempotent.
    pub(crate) fn signal_cancel(&self) {
        self.inner.cancel.store(true, Ordering::SeqCst);
        self.inner.changed.notify_waiters();
    }

    /// Begin an operation: fresh cancel state and a clean slate.
    /// Refuses while another operation is active.
    pub(crate) fn begin(&self, kind: ManagerOperationKind) -> Result<(), String> {
        let mut state = self.inner.state.lock().expect("session lock poisoned");
        if state.phase.is_active() {
            return Err("a backup manager operation is already in progress".to_string());
        }
        self.inner.cancel.store(false, Ordering::SeqCst);
        *state = BackupManagerSessionState {
            revision: state.revision + 1,
            operation_id: state.operation_id + 1,
            phase: match kind {
                ManagerOperationKind::Create
                | ManagerOperationKind::RestorePaired
                | ManagerOperationKind::RestoreDatabase => ManagerOperationPhase::Stopping,
                ManagerOperationKind::Verify => ManagerOperationPhase::Verifying,
                ManagerOperationKind::Delete => ManagerOperationPhase::Deleting,
            },
            kind: Some(kind),
            ..BackupManagerSessionState::default()
        };
        drop(state);
        self.inner.changed.notify_waiters();
        Ok(())
    }

    fn mutate(&self, update: impl FnOnce(&mut BackupManagerSessionState)) {
        {
            let mut state = self.inner.state.lock().expect("session lock poisoned");
            update(&mut state);
            state.revision += 1;
        }
        self.inner.changed.notify_waiters();
    }

    pub(crate) fn set_phase(&self, phase: ManagerOperationPhase) {
        self.mutate(|state| {
            state.phase = phase;
        });
    }

    /// Append one pertinent log line (bounded retention).
    pub(crate) fn log(&self, line: impl Into<String>) {
        self.mutate(|state| {
            state.log_lines.push(line.into());
            if state.log_lines.len() > MAX_LOG_LINES {
                let excess = state.log_lines.len() - MAX_LOG_LINES;
                state.log_lines.drain(..excess);
            }
        });
    }

    pub(crate) fn succeed(
        &self,
        version: Option<String>,
        backup_id: Option<String>,
        safety_backup_id: Option<String>,
    ) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::Succeeded;
            state.error = None;
            state.result_version = version;
            state.result_backup_id = backup_id;
            state.safety_backup_id = safety_backup_id;
        });
    }

    /// Terminal state for a restore that failed over to the
    /// safety pair: the safety pair is serving again.
    pub(crate) fn rolled_back(
        &self,
        detail: String,
        version: Option<String>,
        backup_id: Option<String>,
        safety_backup_id: Option<String>,
    ) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::RolledBack;
            state.error = Some(detail);
            state.result_version = version;
            state.result_backup_id = backup_id;
            state.safety_backup_id = safety_backup_id;
        });
    }

    pub(crate) fn fail(&self, error: impl Into<String>) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::Failed;
            state.error = Some(error.into());
        });
    }

    /// Terminal failure that still reports which backups the
    /// outcome involves (a creation whose restart failed names
    /// the backup it managed to write).
    pub(crate) fn fail_with_backups(
        &self,
        error: impl Into<String>,
        backup_id: Option<String>,
        safety_backup_id: Option<String>,
    ) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::Failed;
            state.error = Some(error.into());
            state.result_backup_id = backup_id;
            state.safety_backup_id = safety_backup_id;
        });
    }

    /// Terminal critical state: the operation could not restore
    /// service by itself. Journal retention and the
    /// recovery-required flag are the caller's to settle.
    pub(crate) fn critical(&self, error: impl Into<String>) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::Critical;
            state.error = Some(error.into());
        });
    }

    pub(crate) fn cancelled(&self) {
        self.mutate(|state| {
            state.phase = ManagerOperationPhase::Cancelled;
            state.error = None;
        });
    }

    pub(crate) fn record_verification(&self, verification: VerificationSnapshot) {
        self.mutate(|state| {
            state.verification = Some(verification);
        });
    }

    /// Await the next session mutation (phase change or cancel
    /// notification). Registration-before-check is the caller's
    /// pattern.
    pub(crate) async fn changed(&self) {
        self.inner.changed.notified().await;
    }

    /// Wait until the session reaches `phase`. Registers the
    /// notification with `enable()` before checking, the same
    /// race-free pattern as the updater session.
    #[cfg(test)]
    pub(crate) async fn wait_for_phase(&self, phase: ManagerOperationPhase) {
        loop {
            let notified = self.inner.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.snapshot().phase == phase {
                return;
            }
            notified.await;
        }
    }
}
