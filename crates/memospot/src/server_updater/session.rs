//! Backend-owned server-updater session state.
//!
//! One session per `AppState`, behind `Arc` + `Notify`: the
//! install/download task owns mutations, commands read snapshots,
//! and the updater window reattaches by polling plus
//! `server-updater-state` events. Cancellation is a per-session
//! flag paired with the change notification — waiters register
//! before checking, so a racing cancel or shutdown signal can
//! never be lost (the `ServerStatus::wait_spawn_failure` pattern).

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use ts_rs::TS;

/// Which whole-server operation the session currently runs.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationKind {
    Install,
    Rollback,
    Recover,
    /// Adopt the bundled server by removing the override tree.
    /// Shares the install commit funnel; the kind stays distinct
    /// so the initial phase is `Stopping` (not `Downloading`)
    /// and cancellation is offered only where the funnel honors it.
    Adopt,
}

/// Session phase, in funnel order plus terminal outcomes.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationPhase {
    Idle,
    Downloading,
    AwaitingConfirmation,
    Extracting,
    Stopping,
    BackingUp,
    Swapping,
    Starting,
    HealthChecking,
    RollingBack,
    Recovering,
    Succeeded,
    RolledBack,
    Failed,
    Cancelled,
    Critical,
}

impl OperationPhase {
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

/// Point-in-time session snapshot: the `get_server_updater_state`
/// active-operation payload and the `server-updater-state` event
/// payload are this same shape. `revision` increases on every
/// mutation so a poll can never regress past an event.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub revision: u64,
    /// Generation of the current/last operation, incremented by
    /// every `begin`. Event watchers key their terminal-break on
    /// this identity, never on revision ordering alone.
    pub operation_id: u64,
    pub phase: OperationPhase,
    pub kind: Option<OperationKind>,
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub awaiting_confirmation: bool,
    pub error: Option<String>,
    pub log_lines: Vec<String>,
    pub result_version: Option<String>,
    pub result_backup_id: Option<String>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            revision: 0,
            operation_id: 0,
            phase: OperationPhase::Idle,
            kind: None,
            received_bytes: 0,
            total_bytes: 0,
            awaiting_confirmation: false,
            error: None,
            log_lines: Vec::new(),
            result_version: None,
            result_backup_id: None,
        }
    }
}

/// Outcome of waiting for the unverified-checksum confirmation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConfirmOutcome {
    Confirmed,
    Cancelled,
}

const MAX_LOG_LINES: usize = 50;
const PROGRESS_NOTIFY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

struct SessionInner {
    state: Mutex<SessionState>,
    changed: Notify,
    cancel: Arc<AtomicBool>,
    confirmed: Mutex<bool>,
    last_progress_notify: Mutex<Option<std::time::Instant>>,
}

/// The single updater session owned by `AppState`. Clones alias
/// the same session, mirroring `ServerStatus`.
#[derive(Clone)]
pub(crate) struct ServerUpdaterSession {
    inner: Arc<SessionInner>,
}

impl Default for ServerUpdaterSession {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::whole_server::OperationSession for ServerUpdaterSession {
    fn is_cancelled(&self) -> bool {
        ServerUpdaterSession::is_cancelled(self)
    }

    fn log(&self, line: String) {
        ServerUpdaterSession::log(self, line);
    }

    fn set_leg_phase(&self, phase: crate::whole_server::LegPhase) {
        self.set_phase(match phase {
            crate::whole_server::LegPhase::Stopping => OperationPhase::Stopping,
            crate::whole_server::LegPhase::BackingUp => OperationPhase::BackingUp,
            crate::whole_server::LegPhase::RollingBack => OperationPhase::RollingBack,
            crate::whole_server::LegPhase::Starting => OperationPhase::Starting,
            crate::whole_server::LegPhase::HealthChecking => OperationPhase::HealthChecking,
        });
    }
}

impl ServerUpdaterSession {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(SessionInner {
                state: Mutex::new(SessionState::default()),
                changed: Notify::new(),
                cancel: Arc::new(AtomicBool::new(false)),
                confirmed: Mutex::new(false),
                last_progress_notify: Mutex::new(None),
            }),
        }
    }

    /// Current snapshot.
    pub(crate) fn snapshot(&self) -> SessionState {
        self.inner
            .state
            .lock()
            .expect("session lock poisoned")
            .clone()
    }

    /// The shared cancel flag for blocking download/extraction
    /// loops. Reset by [`Self::begin`]; set by [`Self::signal_cancel`].
    pub(crate) fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.inner.cancel.clone()
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.inner.cancel.load(Ordering::SeqCst)
    }

    /// Signal cancellation and wake every waiter (download loop,
    /// confirmation wait, snippet boundaries). Idempotent.
    pub(crate) fn signal_cancel(&self) {
        self.inner.cancel.store(true, Ordering::SeqCst);
        self.inner.changed.notify_waiters();
    }

    /// Confirm the unverified-checksum pause. No-op when not
    /// awaiting: a stray confirm must never pre-confirm a later
    /// pause.
    pub(crate) fn confirm(&self) {
        let awaiting = self
            .inner
            .state
            .lock()
            .expect("session lock poisoned")
            .phase
            == OperationPhase::AwaitingConfirmation;
        if !awaiting {
            return;
        }
        let mut confirmed = self.inner.confirmed.lock().expect("confirm lock poisoned");
        *confirmed = true;
        self.inner.changed.notify_waiters();
        drop(confirmed);
    }

    /// Wait until the user confirms or cancellation lands. The
    /// notification is registered (`enable`) before any flag
    /// check, so a signal racing the checks is delivered on the
    /// first poll instead of being lost between check and await.
    pub(crate) async fn wait_confirmation(&self) -> ConfirmOutcome {
        loop {
            let notified = self.inner.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *self.inner.confirmed.lock().expect("confirm lock poisoned") {
                return ConfirmOutcome::Confirmed;
            }
            if self.is_cancelled() {
                return ConfirmOutcome::Cancelled;
            }
            notified.await;
        }
    }

    /// Begin an operation: fresh cancel/confirm state and a clean
    /// progress slate. Refuses while another operation is active.
    pub(crate) fn begin(&self, kind: OperationKind) -> Result<(), String> {
        let mut state = self.inner.state.lock().expect("session lock poisoned");
        if state.phase.is_active() {
            return Err("a server updater operation is already in progress".to_string());
        }
        self.inner.cancel.store(false, Ordering::SeqCst);
        *self.inner.confirmed.lock().expect("confirm lock poisoned") = false;
        *self
            .inner
            .last_progress_notify
            .lock()
            .expect("progress lock poisoned") = None;
        *state = SessionState {
            revision: state.revision + 1,
            operation_id: state.operation_id + 1,
            phase: match kind {
                OperationKind::Install => OperationPhase::Downloading,
                OperationKind::Rollback => OperationPhase::RollingBack,
                OperationKind::Recover => OperationPhase::Recovering,
                OperationKind::Adopt => OperationPhase::Stopping,
            },
            kind: Some(kind),
            ..SessionState::default()
        };
        drop(state);
        self.inner.changed.notify_waiters();
        Ok(())
    }

    fn mutate(&self, update: impl FnOnce(&mut SessionState)) {
        {
            let mut state = self.inner.state.lock().expect("session lock poisoned");
            update(&mut state);
            state.revision += 1;
        }
        self.inner.changed.notify_waiters();
    }

    pub(crate) fn set_phase(&self, phase: OperationPhase) {
        self.mutate(|state| {
            state.phase = phase;
            if phase != OperationPhase::AwaitingConfirmation {
                state.awaiting_confirmation = false;
            }
        });
    }

    /// Enter the checksum confirmation pause.
    pub(crate) fn set_awaiting_confirmation(&self) {
        self.mutate(|state| {
            state.phase = OperationPhase::AwaitingConfirmation;
            state.awaiting_confirmation = true;
        });
    }

    /// Record download progress. Counters always advance (polls
    /// stay fresh); waiters are notified at most every
    /// `PROGRESS_NOTIFY_INTERVAL` or on completion.
    pub(crate) fn progress(&self, received_bytes: u64, total_bytes: u64) {
        let notify = {
            let mut last = self
                .inner
                .last_progress_notify
                .lock()
                .expect("progress lock poisoned");
            let now = std::time::Instant::now();
            let due = last
                .map(|at| now.duration_since(at) >= PROGRESS_NOTIFY_INTERVAL)
                .unwrap_or(true)
                || (total_bytes > 0 && received_bytes >= total_bytes);
            if due {
                *last = Some(now);
            }
            due
        };
        {
            let mut state = self.inner.state.lock().expect("session lock poisoned");
            state.received_bytes = received_bytes;
            state.total_bytes = total_bytes;
            state.revision += 1;
        }
        if notify {
            self.inner.changed.notify_waiters();
        }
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

    pub(crate) fn succeed(&self, version: Option<String>, backup_id: Option<String>) {
        self.mutate(|state| {
            state.phase = OperationPhase::Succeeded;
            state.awaiting_confirmation = false;
            state.result_version = version;
            state.result_backup_id = backup_id;
        });
    }

    pub(crate) fn rolled_back(&self, detail: String, version: Option<String>) {
        self.mutate(|state| {
            state.phase = OperationPhase::RolledBack;
            state.awaiting_confirmation = false;
            state.error = Some(detail);
            state.result_version = version;
        });
    }

    pub(crate) fn fail(&self, error: impl Into<String>) {
        self.mutate(|state| {
            state.phase = OperationPhase::Failed;
            state.awaiting_confirmation = false;
            state.error = Some(error.into());
        });
    }

    /// Terminal critical state: the operation could not restore
    /// service by itself. Journal retention and the
    /// recovery-required flag are the caller's to settle.
    pub(crate) fn critical(&self, error: impl Into<String>) {
        self.mutate(|state| {
            state.phase = OperationPhase::Critical;
            state.awaiting_confirmation = false;
            state.error = Some(error.into());
        });
    }

    pub(crate) fn cancelled(&self) {
        self.mutate(|state| {
            state.phase = OperationPhase::Cancelled;
            state.awaiting_confirmation = false;
            state.error = None;
        });
    }

    /// Await the next session mutation (phase change or progress
    /// notification). Registration-before-check is the caller's
    /// pattern; see [`Self::wait_confirmation`].
    pub(crate) async fn changed(&self) {
        self.inner.changed.notified().await;
    }

    /// Wait until the session reaches `phase`. Registers the
    /// notification with `enable()` before checking, the same
    /// race-free pattern as [`Self::wait_confirmation`].
    #[cfg(test)]
    pub(crate) async fn wait_for_phase(&self, phase: OperationPhase) {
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
