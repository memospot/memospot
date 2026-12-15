//! Lifecycle of the Managed Memos server.
//!
//! One module owns orphan recovery, spawn, and shutdown: the ordering
//! between database migration, PID bookkeeping, process termination,
//! and the SQLite checkpoint lives here, behind injected migration,
//! process, and ping ports.
//! Callers cross one seam: recover at startup, bind the runtime
//! snapshot once, then start and stop through the bound handle.

use crate::paths::PathResolver;
use crate::runtime_config::RuntimeContext;
use crate::sqlite;
use anyhow::{Result, anyhow};
use config::Config;
#[cfg(unix)]
use log::info;
use log::{debug, warn};
use std::collections::HashMap;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::utils::platform::resource_dir as tauri_resource_dir;
use tauri_utils::PackageInfo;
use tokio::sync::Notify;

mod adapters;
mod pid_file;
mod recovery;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;
pub(crate) use adapters::{
    MigrationPort, PingPort, ProcessIdentity, ProcessPort, SpawnSpec, TerminationOutcome,
};
#[cfg(test)]
pub(crate) use adapters::{PortFuture, TerminationFuture};
use adapters::{ProductionMigrationPort, ProductionPingPort, ProductionProcessPort};
use pid_file::{RecordedServer, get_recorded_server, remove_pid_file, save_pid_file};
pub use recovery::RecoveryOutcome;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleState {
    NotStarted,
    Starting,
    Running,
    // A recorded server may still run (verified survivor or
    // unobserved outcome): `start` no-ops, `stop` stays claimable.
    Blocked,
    Stopping,
    Stopped,
}

struct Inner {
    memospot_data: PathBuf,
    migration: Arc<dyn MigrationPort>,
    process: Arc<dyn ProcessPort>,
    ping: Arc<dyn PingPort>,
    lifecycle: Arc<Lifecycle>,
}

/// Single owner of every lifecycle transition.
///
/// Start and stop claim through here instead of locking state inline:
/// `claim_start` waits out an in-flight start and `claim_stop` waits
/// out an in-flight start or stop, so the claim-wait protocol exists
/// once. The `std` mutex is held only briefly and never across an
/// await, so claim guards can release their claim from `Drop`.
struct Lifecycle {
    state: Mutex<LifecycleState>,
    changed: Notify,
}

impl Lifecycle {
    fn new() -> Self {
        Self {
            state: Mutex::new(LifecycleState::NotStarted),
            changed: Notify::new(),
        }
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
    async fn claim_start(self: &Arc<Self>) -> Option<StartingClaim> {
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
    async fn claim_stop(self: &Arc<Self>) -> Option<StopClaim> {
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
struct StartingClaim {
    lifecycle: Arc<Lifecycle>,
}

impl StartingClaim {
    fn mark_running(self) {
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
enum StopProgress {
    Claimed,
    Dispatched,
    Resolved,
    SurvivorPossible,
}

/// Owns the stopping claim until `finish`.
///
/// A claim dropped without `finish` — the stop future panicking or
/// being cancelled mid-sequence — restores the target its progress
/// selects (see `StopProgress`), so a later stop retries the
/// sequence instead of waiting on `Stopping` forever, while a
/// finished stop stays terminally `Stopped`. `Stopped` is only ever
/// reached through `finish`, when termination and any required
/// checkpoint have completed and the PID record was removed unless
/// retained (see `keep_pid_record`).
struct StopClaim {
    lifecycle: Arc<Lifecycle>,
    claimed_from: LifecycleState,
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
    fn mark_termination_dispatched(&mut self) {
        self.progress = StopProgress::Dispatched;
    }

    /// Record that termination is resolved with no verified survivor:
    /// the recorded process exited or was not running, or no process
    /// was recorded. A `Refused` outcome deliberately does not
    /// resolve: it proves nothing about ownership.
    fn mark_termination_resolved(&mut self) {
        self.progress = StopProgress::Resolved;
    }

    /// Record that a verified server is still running after
    /// termination timed out.
    ///
    /// Restoring `Blocked` on unwind keeps a later `start` from
    /// spawning a second server on the same database while the
    /// survivor still runs. The PID file stays in place.
    fn mark_server_may_survive(&mut self) {
        self.progress = StopProgress::SurvivorPossible;
    }

    fn server_may_survive(&self) -> bool {
        self.progress == StopProgress::SurvivorPossible
    }

    /// Whether the PID record must stay for the next launch: a
    /// verified survivor timed out, or a stop claimed from `Blocked`
    /// ended without resolving the recorded server (a `Refused`
    /// outcome proves nothing about it, so dropping the record
    /// would lose the survivor's only handle).
    fn keep_pid_record(&self) -> bool {
        self.server_may_survive()
            || (self.claimed_from == LifecycleState::Blocked
                && self.progress != StopProgress::Resolved)
    }

    fn finish(mut self) {
        self.is_finished = true;
        self.lifecycle
            .transition_if(LifecycleState::Stopping, LifecycleState::Stopped);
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

/// Unbound Managed Memos server lifecycle handle.
///
/// Constructed once at startup with production ports, used for orphan
/// recovery, then bound to the startup runtime snapshot. Clones alias
/// one lifecycle: they share ports and state.
#[derive(Clone)]
pub struct ManagedMemosServer {
    inner: Arc<Inner>,
}

impl ManagedMemosServer {
    /// Production wiring. Pure construction: no I/O, no blocking.
    pub fn system(memospot_data: PathBuf) -> Self {
        Self::with_ports(
            memospot_data,
            Arc::new(ProductionMigrationPort),
            Arc::new(ProductionProcessPort),
            Arc::new(ProductionPingPort),
        )
    }

    pub(crate) fn with_ports(
        memospot_data: PathBuf,
        migration: Arc<dyn MigrationPort>,
        process: Arc<dyn ProcessPort>,
        ping: Arc<dyn PingPort>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                memospot_data,
                migration,
                process,
                ping,
                lifecycle: Arc::new(Lifecycle::new()),
            }),
        }
    }

    /// Capture the startup runtime snapshot for start and stop.
    ///
    /// Consumes the unbound handle so recovery-before-bind ordering
    /// is enforced by construction. The runtime Memospot data path
    /// must be the path this handle was constructed with.
    pub fn bind(self, runtime: RuntimeContext) -> BoundManagedMemosServer {
        assert_eq!(
            self.inner.memospot_data, runtime.paths.memospot_data,
            "managed server bound with a mismatched Memospot data path"
        );
        BoundManagedMemosServer {
            server: self,
            runtime,
        }
    }
}

/// Managed Memos server lifecycle bound to the startup runtime snapshot.
///
/// Start and stop take no runtime argument: both act on the snapshot
/// captured at bind, so an exit path cannot supply a mismatched one.
#[derive(Clone)]
pub struct BoundManagedMemosServer {
    server: ManagedMemosServer,
    runtime: RuntimeContext,
}

impl BoundManagedMemosServer {
    /// Migrate the database, spawn the Managed Memos server, and save
    /// its PID file.
    ///
    /// Preconditions: recovery ran at startup. Database migration runs
    /// inside this call, before the first spawn attempt and while the
    /// lifecycle is in its starting state, so a concurrent stop waits
    /// for migration and the spawn to finish before stopping: shutdown
    /// never exits mid-migration. No-op when the target is not
    /// managed, when already running, when a recorded server may
    /// still be running after an interrupted stop, or when shutdown
    /// has begun or finished. Concurrent start calls wait for the in-flight
    /// attempt; if that attempt fails, a waiter may retry itself,
    /// re-running the now-settled migration check.
    ///
    /// Errors only when both spawn attempts fail. PID save failure
    /// is logged inside and still returns success, matching prior
    /// behavior. Success does not mean API readiness; readiness
    /// probing stays outside. A migration panic propagates to the
    /// caller; the starting claim is released on drop, so a waiting
    /// stop proceeds instead of hanging.
    pub async fn start(&self, config: &Config) -> Result<()> {
        if !self.runtime.active_server.target.is_managed() {
            return Ok(());
        }
        // Released on return or unwind (a migration panic propagates
        // through here), so stop never waits on a dead start.
        let Some(starting_claim) = self.server.inner.lifecycle.claim_start().await else {
            return Ok(());
        };

        // Migration runs under the starting state claimed above, so
        // stop waits for it exactly as it waits for the spawn below.
        self.server
            .inner
            .migration
            .migrate(config, &self.runtime.paths)
            .await;

        let runtime = &self.runtime;
        let env_vars: HashMap<String, String> = prepare_env(runtime);
        let command = runtime.paths.memos_bin.to_string_lossy().to_string();
        let cwd = get_cwd(runtime);

        debug!("working directory: {}", cwd.to_string_lossy());
        debug!("environment: {env_vars:#?}");

        let spec = SpawnSpec {
            program: command.clone(),
            envs: env_vars,
            cwd,
            stream_logs: config.memospot.log.enabled.unwrap_or(false),
        };

        const MAX_RETRIES: usize = 2;
        let mut last_error = anyhow!("failed to spawn Memos server");

        for _ in 1..=MAX_RETRIES {
            match self.server.inner.process.spawn(&spec) {
                Ok(identity) => {
                    let pid_file = runtime.paths.memospot_data.join("memos.pid");
                    // Normalize through lossy UTF-8 so serialization
                    // never fails: a mangled path then simply never
                    // matches its live executable and termination
                    // refuses instead of killing the wrong process.
                    let record = RecordedServer {
                        pid: identity.pid,
                        start_time: identity.start_time,
                        port: runtime.memos.port.filter(|port| *port != 0),
                        executable: Some(PathBuf::from(
                            runtime.paths.memos_bin.to_string_lossy().into_owned(),
                        )),
                    };
                    save_pid_file(&record, &pid_file).await;
                    starting_claim.mark_running();
                    return Ok(());
                }
                Err(e) => {
                    last_error = last_error.context(e);
                    warn!("{last_error}");

                    #[cfg(unix)]
                    {
                        warn!("attempting to add executable permissions to the binary…");
                        if let Err(e) = (|| -> Result<(), anyhow::Error> {
                            let mut perms = fs::metadata(&command)?.permissions();
                            perms.set_mode(0o755);
                            fs::set_permissions(&command, perms)?;
                            Ok(())
                        })() {
                            let perm_err = anyhow!("failed to set permissions").context(e);
                            last_error = last_error.context(perm_err);
                            warn!("{last_error}");
                        } else {
                            info!("permissions added successfully. Attempting to relaunch…");
                        }
                    }
                    continue;
                }
            }
        }

        warn!("exceeded launch retries limit ({MAX_RETRIES}). Giving up.");
        // No inline reset here: dropping `starting_claim` on return
        // owns releasing the starting claim. Resetting and notifying
        // here too would let a waiter reclaim `Starting` before that
        // drop, and the drop would then clobber the new claim.
        Err(last_error)
    }

    /// Stop the Managed Memos server and checkpoint the database
    /// unless the server survives termination.
    ///
    /// Infallible. One execution: concurrent and repeat calls
    /// coalesce onto the first run instead of repeating kill,
    /// checkpoint, and PID removal — unless that first run is
    /// interrupted before finishing, in which case a later call
    /// re-runs the sequence. An interruption leaves the server
    /// startable again when termination resolved, or when a stop
    /// claimed while running was interrupted after dispatch without
    /// a timeout — so a later start spawns a replacement; a repeated
    /// dispatched interruption, a timeout with the server still
    /// running, or an unobserved or unverified outcome otherwise
    /// restores a state
    /// that keeps start from spawning a second server on the same
    /// database until a later stop resolves it;
    /// the PID file stays for the next launch to recover or block
    /// on. Safe to call when start never ran; the full sequence
    /// still cleans up a stale PID file except when the recorded
    /// server survives termination. No-op for unmanaged targets.
    pub async fn stop(&self) {
        let runtime = &self.runtime;
        if !runtime.active_server.target.is_managed() {
            debug!("server is not managed by Memospot. No need to cleanup before exit");
            return;
        }

        let Some(mut stopping_claim) = self.server.inner.lifecycle.claim_stop().await else {
            return;
        };

        debug!("shutting down server…");
        self.server.inner.process.kill_children();
        stopping_claim.mark_termination_dispatched();

        // Shutdown continues on every outcome: a mismatched process
        // is logged and left running while the checkpoint still runs.
        // A timed-out verified survivor still owns the WAL, so
        // checkpointing against it would delay exit for no benefit;
        // skip it. The PID file is kept only for a
        // timed-out verified survivor, or when a stop claimed from
        // `Blocked` ends without resolving: in both cases the record
        // is what lets the next launch recover or block instead of
        // spawning a second server on the same database.
        if let Some(record) = get_recorded_server(&runtime.paths.memospot_data) {
            let identity = record.identity();
            let expected_binary = record
                .executable
                .as_deref()
                .or(Some(runtime.paths.memos_bin.as_path()));
            match self
                .server
                .inner
                .process
                .terminate_pid(identity, expected_binary)
                .await
            {
                TerminationOutcome::Exited => {
                    stopping_claim.mark_termination_resolved();
                    debug!("terminated pid {}", identity.pid);
                }
                TerminationOutcome::NotRunning => {
                    stopping_claim.mark_termination_resolved();
                    debug!("pid {} is not running anymore", identity.pid);
                }
                TerminationOutcome::Refused => {
                    warn!(
                        "refusing to terminate pid {}: process does not match \
                         the recorded Memos server identity",
                        identity.pid
                    );
                }
                TerminationOutcome::TimedOut { .. } => {
                    stopping_claim.mark_server_may_survive();
                    warn!(
                        "timed out terminating pid {}. Leaving the PID file \
                         in place so the next launch can recover it…",
                        identity.pid
                    );
                }
            }
        } else {
            stopping_claim.mark_termination_resolved();
        }

        if !stopping_claim.server_may_survive() {
            let db_file = runtime.paths.memos_db_file.as_ref();
            sqlite::wait_checkpoint(db_file).await;
        }
        if !stopping_claim.keep_pid_record() {
            remove_pid_file(&runtime.paths.memospot_data).await;
        }

        stopping_claim.finish();
        debug!("server shutdown");
    }
}

/// Decide which working directory use for Memos server.
///
/// The front end is not embedded from Memos v0.18.2 to v0.21.0,
/// and it expects to find the `dist` folder in its working directory.
///
/// On Linux, Memos will fail to access a `dist` folder under /usr/bin
/// (where Tauri places the binary), so we look for the `dist` folder
/// following this order of precedence:
/// 1. User-provided working directory from the YAML configuration file.
/// 2. Tauri resource directory.
/// 3. Memospot data directory.
/// 4. Memospot current working directory.
///
/// Finally, if no `dist` folder is found, fall back to Memospot data directory.
fn get_cwd(runtime: &RuntimeContext) -> PathBuf {
    let mut search_paths: Vec<PathBuf> = Vec::new();

    // Prefer user-provided working_dir, if it's not empty.
    if let Some(working_dir) = &runtime.memos.working_dir
        && !working_dir.trim().is_empty()
    {
        let resolver = PathResolver::from_env();
        match resolver.expand_home(working_dir) {
            Ok(expanded) => match resolver.absolute(expanded) {
                Ok(absolute) => search_paths.push(absolute),
                Err(error) => warn!("failed to resolve Memos working directory: {error}"),
            },
            Err(error) => warn!("failed to expand Memos working directory: {error}"),
        }
    }

    let package_info = PackageInfo {
        name: "Memospot".into(), // Same as productName from Tauri.toml. Will resolve to `/usr/lib/Memospot`.
        version: semver::Version::new(0, 0, 0),
        authors: "",
        description: "",
        crate_name: "",
    };
    let resource_dir = tauri_resource_dir(&package_info, &tauri::Env::default())
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    search_paths.extend([
        // Tauri uses `canonicalize()` to resolve the resource directory, which adds a `\\?\` prefix on Windows.
        resource_dir.trim_start_matches(r"\\?\").into(),
        runtime.paths.memospot_data.clone(),
        runtime.paths.memospot_cwd.clone(),
    ]);

    debug!("looking for `dist` folder at {search_paths:#?}");
    for path in search_paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        if path.join("dist").is_dir() {
            return path;
        }
    }
    // Fallback to data directory.
    runtime.paths.memospot_data.clone()
}

/// Make environment variable key suitable for Memos server.
fn make_env_key(key: &str) -> String {
    let uppercased_key = key.to_uppercase().replace("-", "_");
    if uppercased_key.starts_with("MEMOS_") {
        return uppercased_key;
    }
    format!("MEMOS_{uppercased_key}")
}

/// Prepare environment variables for Memos server.
fn prepare_env(runtime: &RuntimeContext) -> HashMap<String, String> {
    // Use the runtime-checked `memospot_data` path, not a user-provided string from config.
    let memos_data = runtime.paths.memos_data.to_string_lossy();
    let mut memos = runtime.memos.clone();
    memos.normalize();
    let managed_vars: HashMap<&str, String> = HashMap::from_iter(vec![
        (
            "demo",
            (memos.mode.as_deref() == Some("demo") || memos.demo == Some(true)).to_string(),
        ),
        ("mode", memos.mode.unwrap_or_default()),
        ("addr", memos.addr.unwrap_or_default()),
        ("port", memos.port.unwrap_or_default().to_string()),
        ("data", memos_data.to_string()),
        // Metrics were removed from Memos v0.20+.
        ("metric", "false".to_string()),
        (
            "instance_url",
            runtime
                .active_server
                .target
                .url()
                .unwrap_or_default()
                .to_string(),
        ),
        // These were added in v0.22.4 and then removed. Sane defaults are hardcoded to prevent user lock-out.
        ("public", "false".to_string()),
        ("password_auth", "true".to_string()),
    ]);

    let mut env_vars: HashMap<String, String> = HashMap::new();

    // Add user-provided environment variables.
    if memos.env.enabled.unwrap_or_default()
        && let Some(memos_env) = &memos.env.vars
    {
        for (key, value) in memos_env {
            env_vars.insert(key.into(), value.into());
        }
    }

    // Add managed environment variables. The default insert()
    // behavior will overwrite the value of an existing key.
    for (key, value) in managed_vars {
        env_vars.insert(make_env_key(key), value);
    }
    env_vars
}
