//! Lifecycle state machine and stop/start claims.
//!
//! Split out of the managed-server root so the root stays the
//! lifecycle seam callers cross (recover, bind, start, stop) while
//! the claim protocol — one owner of every transition, claim
//! guards that restore state on unwind — lives here.

use super::StopOutcome;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LifecycleState {
    NotStarted,
    Starting,
    Running,
    // A recorded server may still run (verified survivor or
    // unobserved outcome): `start` no-ops, `stop` stays claimable.
    Blocked,
    Stopping,
    Stopped,
}

/// Single owner of every lifecycle transition.
///
/// Start and stop claim through here instead of locking state inline:
/// `claim_start` waits out an in-flight start and `claim_stop` waits
/// out an in-flight start or stop, so the claim-wait protocol exists
/// once. The `std` mutex is held only briefly and never across an
/// await, so claim guards can release their claim from `Drop`.
pub(super) struct Lifecycle {
    state: Mutex<LifecycleState>,
    changed: Notify,
    // Outcome of the last finished stop sequence, so a stop claimed
    // after `Stopped` (where no new claim is taken) can report the
    // sequence that actually ran instead of guessing.
    last_stop_outcome: Mutex<Option<StopOutcome>>,
}

impl Lifecycle {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(LifecycleState::NotStarted),
            changed: Notify::new(),
            last_stop_outcome: Mutex::new(None),
        }
    }

    pub(super) fn record_stop_outcome(&self, outcome: StopOutcome) {
        *self
            .last_stop_outcome
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(outcome);
    }

    pub(super) fn last_stop_outcome(&self) -> Option<StopOutcome> {
        self.last_stop_outcome
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    // Recover from poisoning instead of panicking: guards drop during
    // unwinding, and a panicking `Drop` would abort the process.
    fn lock(&self) -> std::sync::MutexGuard<'_, LifecycleState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn transition_if(&self, expected: LifecycleState, next: LifecycleState) {
        {
            let mut state = self.lock();
            if *state == expected {
                *state = next;
            }
        }
        self.changed.notify_waiters();
    }

    /// Wait until the lifecycle state no longer satisfies `should_wait`.
    ///
    /// Each iteration registers for the next state change before
    /// rechecking the state under the lock, so a transition racing
    /// the recheck either is observed by it or wakes the registration:
    /// no lost wakeup. No lock guard is live across the await.
    async fn wait_until(&self, should_wait: impl Fn(LifecycleState) -> bool) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            if !should_wait(*self.lock()) {
                return;
            }
            notified.await;
        }
    }

    /// Claim the starting transition, waiting out an in-flight start.
    ///
    /// Returns `None` when already running, blocked, stopping, or
    /// stopped: the caller is then a no-op. A waiter whose in-flight
    /// attempt failed loops around and may claim the start itself.
    pub(super) async fn claim_start(self: &Arc<Self>) -> Option<StartingClaim> {
        loop {
            // The lock scope ends before any await: `std` guards are
            // not `Send`, and the futures spun from here must be.
            let claimed = {
                let mut state = self.lock();
                match *state {
                    LifecycleState::Running
                    | LifecycleState::Blocked
                    | LifecycleState::Stopping
                    | LifecycleState::Stopped => return None,
                    LifecycleState::Starting => false,
                    LifecycleState::NotStarted => {
                        *state = LifecycleState::Starting;
                        true
                    }
                }
            };
            if claimed {
                return Some(StartingClaim {
                    lifecycle: Arc::clone(self),
                });
            }
            self.wait_until(|state| state == LifecycleState::Starting)
                .await;
        }
    }

    /// Claim the stopping transition, waiting out an in-flight start
    /// or stop.
    ///
    /// Returns `None` when already stopped: the caller is then a
    /// no-op and the first stop's sequence stays the only one.
    pub(super) async fn claim_stop(self: &Arc<Self>) -> Option<StopClaim> {
        loop {
            // The lock scope ends before any await: `std` guards are
            // not `Send`, and the futures spun from here must be.
            let claimed_from = {
                let mut state = self.lock();
                match *state {
                    LifecycleState::Stopped => return None,
                    LifecycleState::Starting | LifecycleState::Stopping => None,
                    LifecycleState::NotStarted
                    | LifecycleState::Running
                    | LifecycleState::Blocked => {
                        let previous = *state;
                        *state = LifecycleState::Stopping;
                        Some(previous)
                    }
                }
            };
            if let Some(claimed_from) = claimed_from {
                return Some(StopClaim {
                    lifecycle: Arc::clone(self),
                    claimed_from,
                    is_finished: false,
                    progress: StopProgress::Claimed,
                });
            }
            self.wait_until(|state| {
                matches!(state, LifecycleState::Starting | LifecycleState::Stopping)
            })
            .await;
        }
    }
}

/// Releases the starting claim when the claiming call returns or unwinds.
///
/// Migration failures panic through setup dialogs; without this guard the
/// unwind would strand the lifecycle in `Starting` and a concurrent stop
/// would wait forever. The guard is also the single owner of the
/// spawn-exhausted reset: resetting inline at the failure site would let
/// a retrying waiter reclaim `Starting` before this drop, and the drop
/// would then clobber the new claim. On the success path the state has
/// already left `Starting`, so the guard is a no-op there.
pub(super) struct StartingClaim {
    lifecycle: Arc<Lifecycle>,
}

impl StartingClaim {
    pub(super) fn mark_running(self) {
        self.lifecycle
            .transition_if(LifecycleState::Starting, LifecycleState::Running);
    }
}

impl Drop for StartingClaim {
    fn drop(&mut self) {
        self.lifecycle
            .transition_if(LifecycleState::Starting, LifecycleState::NotStarted);
    }
}

/// How far an unfinished stop sequence has progressed.
///
/// Decides the state an unfinished claim restores on drop, keyed by
/// the state the claim was taken from: the pre-claim state while
/// only claimed, `NotStarted` once the outcome is resolved, once
/// termination is dispatched while claimed from `Running`, or when
/// no process was recorded, and `Blocked` while a verified survivor
/// may still run or the outcome is otherwise unresolved. `Blocked`
/// (rather than `Running`) preserves that provenance across a retry
/// stop: a second interruption before resolution must not restore
/// `NotStarted`. `Claimed` itself is observable only through a
/// `kill_children` panic: no await separates the claim from the
/// dispatch mark.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopProgress {
    Claimed,
    Dispatched,
    Resolved,
    SurvivorPossible,
}

/// Owns the stopping claim until `finish`.
///
/// A claim dropped without finishing — the stop future panicking or
/// being cancelled mid-sequence — restores the target its progress
/// selects (see `StopProgress`), so a later stop retries the
/// sequence instead of waiting on `Stopping` forever, while a
/// finished shutdown stop stays terminally `Stopped` and a finished
/// restart stop lands where its outcome selects (see
/// `restart_finish_state`). Terminal `Stopped` is only ever reached
/// through `finish`, when termination and any required checkpoint
/// have completed and the PID record was removed unless retained
/// (see `keep_pid_record`).
pub(super) struct StopClaim {
    lifecycle: Arc<Lifecycle>,
    pub(super) claimed_from: LifecycleState,
    is_finished: bool,
    progress: StopProgress,
}

impl StopClaim {
    /// Record that termination has been dispatched to spawned
    /// children.
    ///
    /// Restoring `Running`, as claimed from running, would claim a
    /// process already signalled to terminate, and a later `start`
    /// would no-op on it forever; `NotStarted` may leave a stale PID
    /// file and uncheckpointed WAL behind, which a retry stop cleans
    /// up.
    pub(super) fn mark_termination_dispatched(&mut self) {
        self.progress = StopProgress::Dispatched;
    }

    /// Record that termination is resolved with no verified survivor:
    /// the recorded process exited or was not running, no process
    /// was recorded, or the recorded PID verifiably belongs to
    /// another process. An unverifiable refusal deliberately does
    /// not resolve here: it proves nothing about ownership, and
    /// the finished sequence's typed outcome carries the
    /// distinction instead.
    pub(super) fn mark_termination_resolved(&mut self) {
        self.progress = StopProgress::Resolved;
    }

    /// Record that a verified server is still running after
    /// termination timed out.
    ///
    /// Restoring `Blocked` on unwind keeps a later `start` from
    /// spawning a second server on the same database while the
    /// survivor still runs. The PID file stays in place.
    pub(super) fn mark_server_may_survive(&mut self) {
        self.progress = StopProgress::SurvivorPossible;
    }

    pub(super) fn server_may_survive(&self) -> bool {
        self.progress == StopProgress::SurvivorPossible
    }

    /// Whether the PID record must stay for the next launch: a
    /// verified survivor timed out, or a stop claimed from `Blocked`
    /// ended without resolving the recorded server (a refused
    /// outcome proves nothing about it, so dropping the record
    /// would lose the survivor's only handle).
    pub(super) fn keep_pid_record(&self) -> bool {
        self.server_may_survive()
            || (self.claimed_from == LifecycleState::Blocked
                && self.progress != StopProgress::Resolved)
    }

    /// Finish the shutdown stop: terminally `Stopped`, recording the
    /// sequence outcome for later claimless stops.
    pub(super) fn finish(self, outcome: StopOutcome) {
        self.finish_to(LifecycleState::Stopped, outcome);
    }

    /// Finish a restart stop into the state its outcome selects,
    /// recording the outcome like [`StopClaim::finish`] does.
    pub(super) fn finish_to(mut self, next: LifecycleState, outcome: StopOutcome) {
        self.is_finished = true;
        self.lifecycle.record_stop_outcome(outcome);
        self.lifecycle.transition_if(LifecycleState::Stopping, next);
    }
}

impl Drop for StopClaim {
    fn drop(&mut self) {
        if !self.is_finished {
            let restore_target = match self.progress {
                // A verified survivor may still run: on unwind,
                // block `start` and let a retry stop re-attempt
                // termination, whatever the state before this claim
                // was.
                StopProgress::SurvivorPossible => LifecycleState::Blocked,
                StopProgress::Resolved => LifecycleState::NotStarted,
                // Termination dispatched but outcome unresolved:
                // trusted only when claimed from `Running`, which
                // `kill_children` reached. From any other claimed
                // state the recorded server may still survive (a
                // previous-launch orphan, or provenance spent by an
                // earlier dispatched interruption), so block.
                StopProgress::Dispatched => {
                    if self.claimed_from == LifecycleState::Running {
                        LifecycleState::NotStarted
                    } else {
                        LifecycleState::Blocked
                    }
                }
                StopProgress::Claimed => self.claimed_from,
            };
            self.lifecycle
                .transition_if(LifecycleState::Stopping, restore_target);
        }
    }
}

/// Where a finished restart stop lands.
///
/// Clean and positively-verified-not-running outcomes restart
/// claimable (`NotStarted`) so the next start spawns normally; a
/// verified survivor blocks (`Blocked`); an unverified refusal
/// follows the stop-claim unwind table for a dispatched claim:
/// trusted only when claimed from `Running`, blocked otherwise.
pub(super) fn restart_finish_state(
    claimed_from: LifecycleState,
    outcome: &StopOutcome,
) -> LifecycleState {
    match outcome {
        StopOutcome::CleanStop { .. } | StopOutcome::VerifiedNotRunning => {
            LifecycleState::NotStarted
        }
        StopOutcome::SurvivorPossible => LifecycleState::Blocked,
        StopOutcome::UnverifiedRefused => {
            if claimed_from == LifecycleState::Running {
                LifecycleState::NotStarted
            } else {
                LifecycleState::Blocked
            }
        }
    }
}

/// Terminal-state choice for a finished stop sequence.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopFinish {
    /// App shutdown: terminal `Stopped`.
    Shutdown,
    /// In-process restart preparation: outcome-selected state.
    Restart,
}
