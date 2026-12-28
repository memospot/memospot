//! Lifecycle of the Managed Memos server.
//!
//! One module owns orphan recovery, spawn, and shutdown: the ordering
//! between database migration, PID bookkeeping, process termination,
//! and the SQLite checkpoint lives here, behind injected migration,
//! process, and ping ports.
//! Callers cross one seam: recover at startup, bind the runtime
//! snapshot once, then start and stop through the bound handle.

use crate::runtime_config::RuntimeContext;
use crate::sqlite;
use crate::user_path::{MemosWorkingDirOutcome, UserPaths};
use anyhow::anyhow;
use config::Config;
#[cfg(unix)]
use log::info;
use log::{debug, warn};
use std::collections::HashMap;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tauri::utils::platform::resource_dir as tauri_resource_dir;
use tauri_utils::PackageInfo;
use url::Url;

mod adapters;
mod lifecycle;
mod pid_file;
mod recovery;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
pub(crate) use adapters::{MigrationFuture, TerminationFuture};
pub(crate) use adapters::{
    MigrationPort, PingPort, ProcessIdentity, ProcessPort, SpawnSpec, TerminationOutcome,
};
use adapters::{ProductionMigrationPort, ProductionPingPort, ProductionProcessPort};
use lifecycle::{Lifecycle, LifecycleState, StopFinish, restart_finish_state};
use pid_file::{RecordedServer, get_recorded_server, remove_pid_file, save_pid_file};
pub use recovery::{RecoveryClearKind, RecoveryOutcome};

/// Result of the shutdown WAL checkpoint step of a stop sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointOutcome {
    /// `wal_checkpoint(TRUNCATE)` completed and the `-wal` file is
    /// absent or zero-size (or no database file existed to
    /// checkpoint).
    Verified,
    /// The verifying checkpoint failed; carries the error detail.
    /// The stop sequence continued regardless, as shutdown always
    /// has.
    Failed(String),
    /// No checkpoint was attempted because a verified server may
    /// still hold the database open.
    NotRun,
}

/// Typed outcome of one stop sequence.
///
/// Replaces the old infallible `stop()`: a clean stop carries its
/// checkpoint result, a timed-out verified survivor may still run,
/// an unverified refusal proves nothing about ownership, and every
/// other path positively verifies no recorded server is running
/// (no record, recorded PID gone, recorded PID verified to belong
/// to another process, or a non-managed snapshot). The shutdown
/// caller discards the outcome exactly as it discarded the old
/// unit return.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    /// The recorded server exited and the checkpoint step ran.
    CleanStop { checkpoint: CheckpointOutcome },
    /// Termination timed out on a verified survivor: it may still
    /// run and hold the database. The PID record stays in place.
    SurvivorPossible,
    /// Termination was refused because the live identity could not
    /// be inspected; ownership is unresolved.
    UnverifiedRefused,
    /// No recorded server is running: no record, the recorded PID
    /// is gone, the recorded PID verifiably belongs to another
    /// process, or the snapshot is not managed.
    VerifiedNotRunning,
}

struct Inner {
    memospot_data: PathBuf,
    migration: Arc<dyn MigrationPort>,
    process: Arc<dyn ProcessPort>,
    ping: Arc<dyn PingPort>,
    lifecycle: Arc<Lifecycle>,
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

    /// Capture the shared runtime snapshot cell for start and stop.
    ///
    /// Consumes the unbound handle so recovery-before-bind ordering
    /// is enforced by construction. App state holds the same cell,
    /// so a wholesale rebind there is what the next start acts on.
    /// The snapshot's Memospot data path must be the path this
    /// handle was constructed with.
    pub fn bind(self, runtime: Arc<RwLock<RuntimeContext>>) -> BoundManagedMemosServer {
        assert_eq!(
            self.inner.memospot_data,
            runtime
                .read()
                .expect("runtime lock poisoned")
                .paths
                .memospot_data,
            "managed server bound with a mismatched Memospot data path"
        );
        BoundManagedMemosServer {
            server: self,
            runtime,
        }
    }
}

/// Managed Memos server lifecycle bound to the shared runtime
/// snapshot cell.
///
/// Start and stop take no runtime argument: each snapshots the
/// shared cell once at entry, so an exit path cannot supply a
/// mismatched snapshot, and a hot-restart rebind between calls is
/// exactly what the next start acts on.
#[derive(Clone)]
pub struct BoundManagedMemosServer {
    server: ManagedMemosServer,
    runtime: Arc<RwLock<RuntimeContext>>,
}

/// Why a start attempt failed.
///
/// A fatal migration failure keeps its typed during-start split
/// (see [`crate::init::FatalMigrationError`]): the cold caller maps
/// it back to the historical panic dialog, while hot callers
/// receive the typed error. Spawn exhaustion reports the full
/// attempt error chain.
#[derive(Debug)]
pub enum StartError {
    /// Pre-spawn migration failed fatally before any spawn attempt.
    Migration(crate::init::FatalMigrationError),
    /// Both spawn attempts failed.
    Spawn(anyhow::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Migration(error) => write!(f, "{error}"),
            Self::Spawn(error) => write!(f, "{error:#}"),
        }
    }
}

impl std::error::Error for StartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Migration(error) => Some(error),
            Self::Spawn(_) => None,
        }
    }
}

impl BoundManagedMemosServer {
    /// The shared runtime snapshot cell this handle reads at entry.
    ///
    /// App state holds the same cell; that sharing is what makes a
    /// wholesale rebind atomic for start and stop.
    pub fn runtime_handle(&self) -> Arc<RwLock<RuntimeContext>> {
        self.runtime.clone()
    }

    /// Clone the current runtime snapshot.
    pub(crate) fn runtime_snapshot(&self) -> RuntimeContext {
        self.runtime.read().expect("runtime lock poisoned").clone()
    }

    /// Resolve any PID record left by a previous run, as startup
    /// orphan recovery does.
    ///
    /// For hot restarts whose bound snapshot is non-managed (its
    /// stop sequence spawns nothing and therefore never resolves
    /// the record): a verified survivor from before startup must
    /// be cleared or confirmed gone before a managed spawn may be
    /// allowed onto the same database.
    pub(crate) async fn recover_recorded_server(
        &self,
        previous_memos: &config::Memos,
    ) -> RecoveryOutcome {
        self.server.recover_orphaned_async(previous_memos).await
    }

    /// Live processes running `expected` as their executable,
    /// found through the process port's canonicalized matching.
    /// The full scan runs off the async executor.
    pub(crate) async fn scan_for_executable(
        &self,
        expected: &Path,
    ) -> Option<Vec<ProcessIdentity>> {
        let process = self.server.inner.process.clone();
        let expected_ = expected.to_path_buf();
        tokio::task::spawn_blocking(move || process.find_by_executable(&expected_))
            .await
            .ok()
            .flatten()
    }

    /// Probe API reachability through the bound ping port.
    pub(crate) async fn ping(&self, url: &Url, timeout_millis: u64) -> bool {
        self.server.inner.ping.ping(url, timeout_millis, "").await
    }

    /// Terminate one scan-found process by its verified identity.
    pub(crate) async fn terminate_identity(
        &self,
        identity: ProcessIdentity,
        expected: &Path,
    ) -> TerminationOutcome {
        self.server
            .inner
            .process
            .terminate_pid(identity, Some(expected))
            .await
    }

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
    /// Errors when fatal pre-spawn migration fails
    /// ([`StartError::Migration`]) or when both spawn attempts fail
    /// ([`StartError::Spawn`]). PID save failure is logged inside
    /// and still returns success, matching prior behavior. Success
    /// does not mean API readiness; readiness probing stays
    /// outside. A migration panic (test fakes only; production
    /// returns the typed error) propagates to the caller; the
    /// starting claim is released on drop, so a waiting stop
    /// proceeds instead of hanging.
    pub async fn start(&self, config: &Config) -> std::result::Result<(), StartError> {
        // Snapshot the shared cell once at entry: migration, env,
        // command, and PID record below all act on this snapshot.
        let runtime = self.runtime_snapshot();
        if !runtime.active_server.target.is_managed() {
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
            .migrate(config, &runtime.paths)
            .await
            .map_err(StartError::Migration)?;

        let env_vars: HashMap<String, String> = prepare_env(&runtime);
        let command = runtime.paths.memos_bin.to_string_lossy().to_string();
        let cwd = get_cwd(&runtime);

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
                        if let Err(e) = (|| -> std::result::Result<(), anyhow::Error> {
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
        Err(StartError::Spawn(last_error))
    }

    /// Stop the Managed Memos server for app shutdown and checkpoint
    /// the database unless the server survives termination.
    ///
    /// Finishes terminally `Stopped`, so a later start stays a
    /// no-op (`start_after_stop_is_noop`). Returns the typed
    /// sequence outcome for callers that need it; the shutdown path
    /// discards it exactly as it discarded the old unit return.
    /// One execution: concurrent and repeat calls coalesce onto the
    /// first run instead of repeating kill, checkpoint, and PID
    /// removal — unless that first run is interrupted before
    /// finishing, in which case a later call re-runs the sequence
    /// (see `StopClaim` for the states an interrupted claim
    /// restores). Safe to call when start never ran; the full
    /// sequence still cleans up a stale PID file except when the
    /// recorded server survives termination. Unmanaged targets
    /// report [`StopOutcome::VerifiedNotRunning`].
    pub async fn stop(&self) -> StopOutcome {
        self.run_stop_sequence(StopFinish::Shutdown).await
    }

    /// Stop the Managed Memos server so a later start claims
    /// normally and spawns a replacement.
    ///
    /// Runs the same termination, checkpoint, and PID-removal
    /// sequence as [`BoundManagedMemosServer::stop`] and returns
    /// its typed outcome, but a finished sequence does not go
    /// terminal: clean and positively-verified-not-running outcomes
    /// finish `NotStarted`, a verified survivor finishes `Blocked`,
    /// and an unverified refusal finishes where the stop-claim
    /// unwind table puts an unfinished dispatched claim (`NotStarted`
    /// only when claimed from `Running`). An interruption mid-sequence
    /// restores state by the same unwind table, so a later start can
    /// never spawn a second server on a database a survivor may
    /// still hold.
    pub async fn stop_for_restart(&self) -> StopOutcome {
        self.run_stop_sequence(StopFinish::Restart).await
    }

    /// The one stop sequence behind both finishes.
    ///
    /// Shutdown continues on every outcome: a mismatched process is
    /// logged and left running while the checkpoint still runs. A
    /// timed-out verified survivor still owns the WAL, so
    /// checkpointing against it would delay exit for no benefit;
    /// skip it. The PID file is kept for a timed-out verified
    /// survivor, when a stop claimed from `Blocked` ends without
    /// resolving, and whenever a restart stop finishes `Blocked`:
    /// in every case the record is what lets the next launch (or
    /// retry) recover or block instead of spawning a second server
    /// on the same database. The checkpoint step is verifying and
    /// its result rides the outcome; a failure only warns, as the
    /// shutdown wait always has.
    async fn run_stop_sequence(&self, finish: StopFinish) -> StopOutcome {
        // Snapshot the shared cell once at entry, like `start`.
        let runtime = self.runtime_snapshot();
        if !runtime.active_server.target.is_managed() {
            debug!("server is not managed by Memospot. No need to cleanup before exit");
            return StopOutcome::VerifiedNotRunning;
        }

        let Some(mut stopping_claim) = self.server.inner.lifecycle.claim_stop().await else {
            return self
                .server
                .inner
                .lifecycle
                .last_stop_outcome()
                .unwrap_or(StopOutcome::VerifiedNotRunning);
        };
        let claimed_from = stopping_claim.claimed_from;

        debug!("shutting down server…");
        let dispatched_pids = self.server.inner.process.kill_children();
        stopping_claim.mark_termination_dispatched();

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum TerminationKind {
            Exited,
            NotRunning,
            VerifiedOtherProcess,
            IdentityUnverifiable,
            TimedOut,
            NoRecord,
        }

        let termination =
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
                        TerminationKind::Exited
                    }
                    TerminationOutcome::NotRunning => {
                        stopping_claim.mark_termination_resolved();
                        // `kill_children` exits fast servers (a
                        // fresh demo database) before this first
                        // poll, which then reports the recorded
                        // pid simply gone: when the dispatch
                        // signalled that exact child, this stop
                        // terminated it — a clean stop, not a
                        // server that was already down.
                        if dispatched_pids.contains(&identity.pid) {
                            debug!("terminated pid {}", identity.pid);
                            TerminationKind::Exited
                        } else {
                            debug!("pid {} is not running anymore", identity.pid);
                            TerminationKind::NotRunning
                        }
                    }
                    TerminationOutcome::VerifiedOtherProcess => {
                        // Positively verified not-our-process: the
                        // recorded server is resolved gone, so the
                        // claim outcome resolves (unlike the
                        // unverifiable refusal below) and the stale
                        // PID record is cleaned up even from
                        // `Blocked`.
                        stopping_claim.mark_termination_resolved();
                        warn!(
                            "refusing to terminate pid {}: process does not match \
                         the recorded Memos server identity",
                            identity.pid
                        );
                        TerminationKind::VerifiedOtherProcess
                    }
                    TerminationOutcome::IdentityUnverifiable => {
                        warn!(
                            "refusing to terminate pid {}: could not verify the \
                         live process identity against the recorded Memos \
                         server identity",
                            identity.pid
                        );
                        TerminationKind::IdentityUnverifiable
                    }
                    TerminationOutcome::TimedOut { .. } => {
                        stopping_claim.mark_server_may_survive();
                        warn!(
                            "timed out terminating pid {}. Leaving the PID file \
                         in place so the next launch can recover it…",
                            identity.pid
                        );
                        TerminationKind::TimedOut
                    }
                }
            } else {
                stopping_claim.mark_termination_resolved();
                TerminationKind::NoRecord
            };

        let checkpoint = if stopping_claim.server_may_survive() {
            CheckpointOutcome::NotRun
        } else {
            let db_file = runtime.paths.memos_db_file.as_path();
            if db_file.exists() {
                match sqlite::checkpoint_verified(db_file).await {
                    Ok(()) => CheckpointOutcome::Verified,
                    Err(error) => {
                        warn!(
                            "failed to checkpoint WAL: {error}. \
                             Continuing without a verified checkpoint…"
                        );
                        CheckpointOutcome::Failed(error.to_string())
                    }
                }
            } else {
                CheckpointOutcome::Verified
            }
        };

        let outcome = match termination {
            TerminationKind::Exited => StopOutcome::CleanStop { checkpoint },
            TerminationKind::TimedOut => StopOutcome::SurvivorPossible,
            TerminationKind::IdentityUnverifiable => StopOutcome::UnverifiedRefused,
            TerminationKind::NotRunning
            | TerminationKind::VerifiedOtherProcess
            | TerminationKind::NoRecord => StopOutcome::VerifiedNotRunning,
        };

        // Keep the PID record whenever the finished state blocks a
        // later start: a survivor, an unresolved claim from
        // `Blocked`, or a restart stop finishing `Blocked` (an
        // unverified refusal claimed from a non-running state).
        // Dropping it there would let a retry conclude
        // not-running from the missing record and spawn beside a
        // possibly still-recorded orphan.
        let finishes_blocked = matches!(finish, StopFinish::Restart)
            && restart_finish_state(claimed_from, &outcome) == LifecycleState::Blocked;
        if !stopping_claim.keep_pid_record() && !finishes_blocked {
            remove_pid_file(&runtime.paths.memospot_data).await;
        }

        match finish {
            StopFinish::Shutdown => stopping_claim.finish(outcome.clone()),
            StopFinish::Restart => {
                let next = restart_finish_state(claimed_from, &outcome);
                stopping_claim.finish_to(next, outcome.clone());
            }
        }
        debug!("server shutdown");
        outcome
    }
}

/// Decide which working directory use for Memos server.
///
/// The front end is not embedded from Memos v0.18.2 to v0.21.0,
/// and it expects to find the `dist` folder in its working directory.
///
/// On Linux, Memos will fail to access a `dist` folder under /usr/bin
/// (where Tauri places the binary), so we look for the `dist` folder
/// following this order of precedence (see [`effective_dist_dir`]
/// for the override-tier rule):
/// 1. User-provided working directory from the YAML configuration file.
/// 2. Tauri resource directory.
/// 3. Memospot data directory.
/// 4. Memospot current working directory.
///
/// Finally, if no `dist` folder is found, fall back to Memospot data directory.
fn get_cwd(runtime: &RuntimeContext) -> PathBuf {
    effective_dist_dir(runtime).unwrap_or_else(|| runtime.paths.memospot_data.clone())
}

/// First and last Memos versions whose frontend is not embedded
/// and must be found as a `dist` folder in the working
/// directory (see [`get_cwd`]). The bundled adopt preflight
/// refuses a tag in this range when no dist resolves instead of
/// adopting onto a frontend-less server.
pub(crate) const NON_EMBEDDED_DIST_FIRST: semver::Version = semver::Version::new(0, 18, 2);
pub(crate) const NON_EMBEDDED_DIST_LAST: semver::Version = semver::Version::new(0, 21, 0);

/// The directory whose `dist` tree the spawn working directory
/// serves, when any candidate carries one.
///
/// Origin-aware: an override-tier binary is paired with the
/// override `dist` first (a configured working directory serves
/// other binaries, and a stale override dist must never pair
/// with a bundled or explicit binary). Other origins keep the
/// historical order: configured working directory, resource
/// directory, data directory, executable directory.
pub(crate) fn effective_dist_dir(runtime: &RuntimeContext) -> Option<PathBuf> {
    let mut search_paths: Vec<PathBuf> = Vec::new();

    let origin = crate::startup::binary_origin(
        &runtime.paths.memos_bin,
        runtime.memos.binary_path.as_deref(),
        &runtime.paths.memospot_data,
    );
    if origin == crate::paired_backup::BinaryOrigin::Override {
        search_paths.push(
            crate::server_updater::updater_paths(&runtime.paths.memospot_data).active_dir,
        );
    }

    // Prefer a configured working directory that resolves to an existing
    // directory.
    let user_paths = UserPaths::from_env(runtime.paths.memospot_data.clone());
    if let MemosWorkingDirOutcome::Resolved(path) =
        user_paths.memos_working_dir(runtime.memos.working_dir.as_deref())
    {
        search_paths.push(path);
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
            return Some(path);
        }
    }
    None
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
