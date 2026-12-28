//! Startup resolution.
//!
//! One call resolves everything `run()` needs before building the Tauri
//! application: the ensured data directory, the loaded configuration, the
//! effective Memos settings, the server target, the Memos binary, updater
//! due-ness, and the window title.
//!
//! Ordering invariants the caller must not reorder:
//! - orphaned-server recovery runs before port resolution, with the
//!   effective settings (including debug overrides); a blocked
//!   recovery aborts resolution only once the resolved target is
//!   known to be managed,
//! - the resolved port is persisted into the current configuration only
//!   when `is_debug` is false; debug overrides never reach the file,
//! - `initial_config` is cloned from the loaded configuration before any
//!   startup mutation (resolved port, updater timestamp).
//!
//! Failures are returned as [`StartupError`] variants carrying data only;
//! the caller owns reporting them (panic dialogs with localized copy).
//!
//! Configuration-provided process env vars are applied by the caller after
//! resolution, so they do not influence sandbox detection or binary
//! search during the plan.

use crate::init::check_writable;
use crate::managed_server::RecoveryOutcome;
use crate::paths::PathResolver;
use crate::remote::{ServerTarget, resolve_server_target};
#[cfg(any(debug_assertions, test))]
use crate::runtime_config::apply_debug_overrides;
use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
use crate::updater;
use crate::user_path::{MemosBinaryOutcome, MemosDataOutcome, UserPaths};
use config::{Config, Memos};
use dialog::*;
use log::{debug, info, warn};
use std::env;
use std::env::consts::OS;
use std::fs;
use std::path::{Path, PathBuf};

/// Why startup resolution failed.
///
/// Variants carry the context the dialog copy needs (paths, reasons) and
/// nothing localized; mapping them to user-facing copy is the caller's job.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupError {
    /// The application data directory could not be created.
    DataDirectoryCreate { path: PathBuf, error: String },
    /// The application data path exists but is not a directory.
    DataDirectoryIsFile { path: PathBuf },
    /// The application data directory is not writable.
    DataDirectoryNotWritable { path: PathBuf, error: String },
    /// The configuration file could not be created.
    ConfigFileCreate { path: PathBuf, error: String },
    /// The configuration path is a directory.
    ConfigIsDirectory { path: PathBuf },
    /// The configuration file is not writable.
    ConfigNotWritable { path: PathBuf, error: String },
    /// A configured custom Memos data directory could not be resolved.
    CustomMemosDataDirectory { path: PathBuf },
    /// An existing Memos database file is not writable.
    DatabaseFileNotWritable { path: PathBuf, error: String },
    /// No free port is available.
    NoFreePort,
    /// A verified orphaned Memos server from a previous run is still
    /// running on the same database and could not be terminated, so
    /// no second managed server may be spawned.
    OrphanedServerUnterminable {
        port: u16,
        pid: u32,
        executable: PathBuf,
        config_path: PathBuf,
    },
    /// The Memos server binary was not found in any searched location.
    MemosBinaryNotFound,
}

/// Why factored runtime resolution failed.
///
/// The subset of [`StartupError`] that resolution itself can now
/// produce, kept typed so hot callers receive an error instead of a
/// panic dialog. Cold startup converts each variant back to its
/// matching `StartupError` (see the `From` impl), so the dialogs
/// and their precedence are unchanged.
#[derive(Debug, PartialEq, Eq)]
pub enum ResolveRuntimeError {
    /// A configured custom Memos data directory could not be resolved.
    CustomMemosDataDirectory { path: PathBuf },
    /// An existing Memos database file is not writable.
    DatabaseFileNotWritable { path: PathBuf, error: String },
    /// The Memos server binary was not found in any searched location.
    MemosBinaryNotFound,
}

impl std::fmt::Display for ResolveRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CustomMemosDataDirectory { path } => {
                write!(
                    f,
                    "custom Memos data directory is not usable: {}",
                    path.display()
                )
            }
            Self::DatabaseFileNotWritable { path, error } => {
                write!(
                    f,
                    "database file {} is not writable: {error}",
                    path.display()
                )
            }
            Self::MemosBinaryNotFound => {
                write!(f, "Memos server binary not found in any searched location")
            }
        }
    }
}

impl std::error::Error for ResolveRuntimeError {}

impl From<ResolveRuntimeError> for StartupError {
    fn from(error: ResolveRuntimeError) -> Self {
        match error {
            ResolveRuntimeError::CustomMemosDataDirectory { path } => {
                Self::CustomMemosDataDirectory { path }
            }
            ResolveRuntimeError::DatabaseFileNotWritable { path, error } => {
                Self::DatabaseFileNotWritable { path, error }
            }
            ResolveRuntimeError::MemosBinaryNotFound => Self::MemosBinaryNotFound,
        }
    }
}

/// Configuration loader behind [`Ports::load_config`].
type LoadConfig = dyn Fn(&Path) -> Result<Config, StartupError>;

/// Host effects the plan cannot own: interactive configuration loading,
/// the free-port probe, and orphaned-server recovery.
///
/// Production closes over the real wiring; tests stub each field. The
/// probe field accepts `portpicker::find_free_port` directly.
pub struct Ports {
    pub load_config: Box<LoadConfig>,
    pub find_free_port: Box<dyn Fn(u16) -> Option<u16>>,
    pub recover_orphaned: Box<dyn Fn(&Memos) -> RecoveryOutcome>,
}

/// Host-derived values the plan needs but does not produce.
///
/// Paths, version, clock, sandbox detection, and build mode arrive as
/// plain values so plan tests run deterministically with temp directories.
pub struct StartupInputs {
    /// Resolved application data directory (not yet ensured to exist).
    pub memospot_data: PathBuf,
    /// Current executable directory, searched for the Memos binary.
    pub memospot_cwd: PathBuf,
    /// Application version from the Tauri package info.
    pub app_version: String,
    /// Current Unix time in seconds.
    pub now_secs: u64,
    /// Whether the app runs inside a Flatpak sandbox, captured from the
    /// process environment before resolution.
    pub is_flatpak: bool,
    /// Whether this is a debug build (overrides apply, port not persisted).
    pub is_debug: bool,
    /// Injected host effects.
    pub ports: Ports,
}

/// What startup found in the server-updater install journal.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum UpdaterJournalPlan {
    /// No journal, or none requiring action.
    None,
    /// A pre-spawn `backed_up` journal whose override still
    /// matches the backup: delete it after single-instance
    /// arbitration (setup owns the mutation).
    AutoClear,
    /// An active journal blocks spawning until the updater
    /// screen's recovery retry restores the paired backup.
    RecoveryRequired,
}

impl UpdaterJournalPlan {
    pub fn requires_recovery(&self) -> bool {
        matches!(self, Self::RecoveryRequired)
    }
}

/// The whole startup decision: everything `run()` needs to execute.
///
/// `current_config` already carries startup mutations (resolved port in
/// release builds, updater timestamp when due); `initial_config` is the
/// configuration exactly as loaded, for baseline comparisons.
#[derive(Debug, PartialEq)]
pub struct StartupPlan {
    pub runtime: RuntimeContext,
    pub initial_config: Config,
    pub current_config: Config,
    pub updater_due: bool,
    pub updater_journal: UpdaterJournalPlan,
    pub main_title: String,
    /// Previous port with an unmanaged Memos responder, when startup
    /// will spawn the managed server on a different port.
    ///
    /// `Some` only for a managed target whose effective port differs
    /// from the previous port that answered; the caller owns reporting
    /// it as a non-blocking warning naming both ports.
    pub unmanaged_responder_port: Option<u16>,
}

/// Resolve the startup plan from the host inputs.
///
/// Orphan recovery always precedes the port probe. On failure the first
/// failing step's [`StartupError`] is returned and no later step runs.
pub fn resolve(inputs: StartupInputs) -> Result<StartupPlan, StartupError> {
    let StartupInputs {
        memospot_data,
        memospot_cwd,
        app_version,
        now_secs,
        is_flatpak,
        is_debug,
        ports,
    } = inputs;

    ensure_data_directory(&memospot_data)?;

    let config_path = memospot_data.join("memospot.yaml");
    let mut current_config = (ports.load_config)(&config_path)?;
    let initial_config = current_config.clone();

    // Effective Memos settings for the running server, including debug-only
    // overrides that never enter the current configuration.
    let mut effective_memos = current_config.memos.clone();
    #[cfg(any(debug_assertions, test))]
    if is_debug {
        apply_debug_overrides(&mut effective_memos);
    }

    // Server-updater journal pre-check (read-only): an active
    // journal yields recovery-required instead of any
    // orphan-abort panic dialog below. Auto-clear deletion and
    // the staging sweep defer to setup, after single-instance
    // arbitration, so a second instance can never mutate a live
    // session's journal here.
    let updater_paths = crate::server_updater::updater_paths(&memospot_data);
    let mut journal_outcome = crate::server_updater::journal::startup_outcome(&updater_paths);
    let recovery_required = journal_outcome
        == crate::server_updater::journal::StartupJournalOutcome::RecoveryRequired;

    // Cleanup orphaned Memos processes using the effective startup port.
    // Recovery runs here, before port resolution below replaces it.
    let recovery = (ports.recover_orphaned)(&effective_memos);

    let preferred_port = effective_memos.port.unwrap_or_default();
    let effective_port =
        (ports.find_free_port)(preferred_port).ok_or(StartupError::NoFreePort)?;
    effective_memos.port = Some(effective_port);
    if !is_debug {
        // Persist the resolved port in the current configuration, as before.
        // In debug builds the port override is runtime-only and must not
        // reach the configuration file.
        current_config.memos.port = Some(effective_port);
    }

    // Factored resolution: the snapshot carries the effective Memos
    // settings (debug overrides applied, probed port in place), so
    // the runtime built here is exactly the runtime the unfactored
    // sequence built. Two of its errors (custom data directory,
    // database writability) today surface only after the orphan
    // gate below; preserve that precedence when a blocked recovery
    // meets a managed target by checking the gate first on those
    // paths. The recomputation runs only on that double-fault
    // path.
    let mut snapshot_config = current_config.clone();
    snapshot_config.memos = effective_memos.clone();
    let runtime = match resolve_runtime(
        &snapshot_config,
        &memospot_data,
        &memospot_cwd,
        &app_version,
        is_debug,
    ) {
        Ok(runtime) => runtime,
        Err(error) => {
            if recovery_required {
                // An active journal turns every resolution failure
                // into the recovery-required plan below: no panic
                // dialog, and the retry re-resolves after the user
                // repairs configuration. The fallback runtime only
                // carries best-effort paths for the recovery UI.
                fallback_runtime(
                    &snapshot_config,
                    &effective_memos,
                    effective_port,
                    &memospot_data,
                    &memospot_cwd,
                    &app_version,
                )
            } else if matches!(
                error,
                ResolveRuntimeError::CustomMemosDataDirectory { .. }
                    | ResolveRuntimeError::DatabaseFileNotWritable { .. }
            ) {
                if matches!(recovery, RecoveryOutcome::Blocked { .. })
                    && let Ok((_, target)) = resolve_target_and_binary(
                        &snapshot_config,
                        &effective_memos,
                        &memospot_data,
                        &memospot_cwd,
                    )
                    && target.is_managed()
                    && let RecoveryOutcome::Blocked {
                        pid,
                        port,
                        executable,
                    } = recovery.clone()
                {
                    return Err(StartupError::OrphanedServerUnterminable {
                        port,
                        pid,
                        executable,
                        config_path,
                    });
                }
                return Err(error.into());
            } else {
                return Err(error.into());
            }
        }
    };

    // Auto-clear only survives when no drift appeared during
    // resolution: a moved database or a shadowing explicit
    // binary turns it into recovery-required naming the drift.
    if let crate::server_updater::journal::StartupJournalOutcome::AutoClear(ref journal) =
        journal_outcome
    {
        let shadowed = !effective_memos
            .binary_path
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
            && !same_path(&runtime.paths.memos_bin, &updater_paths.active_binary);
        if shadowed || !same_path(&runtime.paths.memos_db_file, &journal.database_file) {
            warn!(
                "server-updater journal drift at startup (database {} vs {}, \
                 binary {} vs {}); recovery required",
                runtime.paths.memos_db_file.display(),
                journal.database_file.display(),
                runtime.paths.memos_bin.display(),
                updater_paths.active_binary.display(),
            );
            journal_outcome =
                crate::server_updater::journal::StartupJournalOutcome::RecoveryRequired;
        }
    }
    let recovery_required = journal_outcome
        == crate::server_updater::journal::StartupJournalOutcome::RecoveryRequired;

    let server_target = &runtime.active_server.target;

    // Fail closed only for a managed target: a verified orphan that
    // survived recovery would share its database with the server
    // about to spawn. Remote and invalid targets spawn no local
    // server, so the orphan never blocks them. Returning here keeps
    // the PID file and the configuration file untouched.
    let mut unmanaged_responder_port = None;
    match recovery {
        RecoveryOutcome::Blocked {
            pid,
            port,
            executable,
        } => {
            if server_target.is_managed() && !recovery_required {
                return Err(StartupError::OrphanedServerUnterminable {
                    port,
                    pid,
                    executable,
                    config_path,
                });
            }
            warn!(
                "orphaned Memos server (PID: {pid}) could not be terminated, \
                 but no local server will be spawned for this target. Leaving it running…"
            );
        }
        RecoveryOutcome::UnmanagedResponder { port: prev_port } => {
            if server_target.is_managed() && prev_port != 0 && prev_port != effective_port {
                unmanaged_responder_port = Some(prev_port);
            } else {
                debug!(
                    "unmanaged Memos responder on port {prev_port} needs no warning for this target"
                );
            }
        }
        RecoveryOutcome::Clear(_) => {}
    }

    // The demo purge lived inside the old database-file step, after
    // the orphan gate; it stays there on the cold path. Resolution
    // itself never purges, so hot callers can defer it until after
    // the old server stopped.
    // Cold behavior preserved: warn through the historical dialog
    // and continue; the typed error is for hot callers' funnel.
    if let Err(error) = purge_demo_databases(&effective_memos, &runtime.paths.memos_data) {
        warn_dialog!("Failed to remove demo database:\n{}", error);
    }

    let updater_due = updater::enabled_for(&current_config, is_flatpak)
        && updater::due_at(&current_config, now_secs);
    if updater_due {
        current_config.memospot.updater.last_check = Some(now_secs);
    }

    let main_title = match server_target {
        ServerTarget::Managed { .. } => {
            if is_debug {
                "Memospot - DEBUG".to_string()
            } else {
                "Memospot".to_string()
            }
        }
        ServerTarget::Remote { url } => {
            let url = url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches("/");
            format!("Memospot - {url}")
        }
        ServerTarget::Invalid { .. } | ServerTarget::InvalidBinary { .. } => {
            "Memospot".to_string()
        }
    };

    Ok(StartupPlan {
        runtime,
        initial_config,
        current_config,
        updater_due,
        updater_journal: match journal_outcome {
            crate::server_updater::journal::StartupJournalOutcome::None => {
                UpdaterJournalPlan::None
            }
            crate::server_updater::journal::StartupJournalOutcome::AutoClear(_) => {
                UpdaterJournalPlan::AutoClear
            }
            crate::server_updater::journal::StartupJournalOutcome::RecoveryRequired => {
                UpdaterJournalPlan::RecoveryRequired
            }
        },
        main_title,
        unmanaged_responder_port,
    })
}

fn ensure_data_directory(path: &Path) -> Result<(), StartupError> {
    if !path.exists() {
        fs::create_dir_all(path).map_err(|error| StartupError::DataDirectoryCreate {
            path: path.to_path_buf(),
            error: error.to_string(),
        })?;
    }
    if !path.is_dir() {
        return Err(StartupError::DataDirectoryIsFile {
            path: path.to_path_buf(),
        });
    }
    check_writable(path).map_err(|error| StartupError::DataDirectoryNotWritable {
        path: path.to_path_buf(),
        error: error.to_string(),
    })?;
    Ok(())
}

/// Resolve a fresh runtime snapshot from an effective configuration
/// snapshot, with no dialogs and no side effects beyond path
/// resolution.
///
/// The snapshot's `memos` settings are authoritative and already
/// effective: callers apply debug overrides
/// ([`apply_debug_overrides`] when `is_debug`) and set `memos.port`
/// to the effective port (probed on cold paths, preferred-then-
/// probed on hot paths) before calling. `is_debug` here forces
/// only mode/demo parity; it deliberately does not adjust the
/// port again. The demo purge is NOT part of resolution: callers
/// run [`purge_demo_databases`] at their own sequencing point
/// (cold: after the orphan gate; hot: after the old server
/// stopped). Errors are typed ([`ResolveRuntimeError`]); cold
/// startup converts them to `StartupError` dialogs unchanged.
pub fn resolve_runtime(
    config_snapshot: &Config,
    memospot_data: &Path,
    memospot_cwd: &Path,
    app_version: &str,
    is_debug: bool,
) -> Result<RuntimeContext, ResolveRuntimeError> {
    #[cfg(any(debug_assertions, test))]
    let mut effective_memos = config_snapshot.memos.clone();
    #[cfg(not(any(debug_assertions, test)))]
    let effective_memos = config_snapshot.memos.clone();
    #[cfg(any(debug_assertions, test))]
    if is_debug {
        // Debug demo parity only. The snapshot port is already the
        // effective (probed) port; re-applying the debug port bump
        // would silently move the server off it.
        effective_memos.mode = Some("demo".to_string());
        effective_memos.demo = Some(true);
    }
    #[cfg(not(any(debug_assertions, test)))]
    let _ = is_debug;

    let (memos_bin, server_target) = resolve_target_and_binary(
        config_snapshot,
        &effective_memos,
        memospot_data,
        memospot_cwd,
    )?;

    let user_paths = UserPaths::from_env(memospot_data.to_path_buf());
    let memos_data = match user_paths.memos_data(effective_memos.data.as_deref()) {
        MemosDataOutcome::Default(path) | MemosDataOutcome::Resolved(path) => path,
        MemosDataOutcome::Invalid(path) => {
            return Err(ResolveRuntimeError::CustomMemosDataDirectory { path });
        }
    };
    check_database_files_writable(&effective_memos, &memos_data)?;
    let memos_db_file = database_file_path(&effective_memos, &memos_data);

    let user_agent = resolve_user_agent(config_snapshot, app_version);

    Ok(RuntimeContext {
        paths: RuntimePaths {
            memos_bin,
            memos_data,
            memos_db_file,
            memospot_config_file: memospot_data.join("memospot.yaml"),
            memospot_cwd: memospot_cwd.to_path_buf(),
            memospot_data: memospot_data.to_path_buf(),
        },
        active_server: ActiveServer {
            target: server_target,
            user_agent,
        },
        memos: effective_memos,
    })
}

/// Whether two paths denote the same file, canonicalizing both
/// when possible (symlinked data directories, macOS `/tmp`).
pub(crate) fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// The Memos version bundled with this Memospot build, baked per
/// artifact at build time from `server-dist/MEMOS_VERSION.txt` by
/// the workspace build internals. `None` on
/// builds made without a downloaded bundled binary (lint/test dummies,
/// custom local builds): callers must report the bundled version as
/// unknown rather than invent one.
pub(crate) const BUNDLED_MEMOS_VERSION: Option<&str> =
    match option_env!("MEMOSPOT_BUNDLED_MEMOS_VERSION") {
        Some(tag) if !tag.is_empty() => Some(tag),
        _ => None,
    };

/// The tier a resolved binary came from: an explicitly configured
/// `binary_path` wins, then the server-updater override, then the
/// bundled search.
pub(crate) fn binary_origin(
    memos_bin: &Path,
    configured_binary_path: Option<&str>,
    memospot_data: &Path,
) -> crate::paired_backup::BinaryOrigin {
    use crate::paired_backup::BinaryOrigin;
    if configured_binary_path
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
    {
        let override_binary = crate::server_updater::updater_paths(memospot_data).active_binary;
        if same_path(memos_bin, &override_binary) {
            return BinaryOrigin::Override;
        }
        BinaryOrigin::Bundled
    } else {
        BinaryOrigin::Explicit
    }
}

fn resolve_user_agent(config_snapshot: &Config, app_version: &str) -> String {
    config_snapshot
        .memospot
        .remote
        .user_agent
        .as_deref()
        .filter(|v| !v.is_empty() && config_snapshot.memospot.remote.enabled.unwrap_or_default())
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            format!("Mozilla/5.0 (x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Memospot/{app_version}")
        })
}

/// Best-effort runtime for the recovery-required plan when real
/// resolution failed: paths come from the same user-path outcomes
/// resolution uses, with the deterministic override binary when
/// unset. No spawn ever reads this snapshot's binary while
/// recovery is required; the retry re-resolves for real.
fn fallback_runtime(
    config_snapshot: &Config,
    effective_memos: &Memos,
    effective_port: u16,
    memospot_data: &Path,
    memospot_cwd: &Path,
    app_version: &str,
) -> RuntimeContext {
    let user_paths = UserPaths::from_env(memospot_data.to_path_buf());
    let memos_bin = match user_paths.memos_binary(effective_memos.binary_path.as_deref()) {
        MemosBinaryOutcome::Resolved(path) | MemosBinaryOutcome::Unusable(path) => path,
        MemosBinaryOutcome::Unset => {
            crate::server_updater::updater_paths(memospot_data).active_binary
        }
        MemosBinaryOutcome::Unresolved(configured) => PathBuf::from(configured),
    };
    let memos_data = match user_paths.memos_data(effective_memos.data.as_deref()) {
        MemosDataOutcome::Default(path)
        | MemosDataOutcome::Resolved(path)
        | MemosDataOutcome::Invalid(path) => path,
    };
    RuntimeContext {
        paths: RuntimePaths {
            memos_db_file: database_file_path(effective_memos, &memos_data),
            memos_bin,
            memos_data,
            memospot_config_file: memospot_data.join("memospot.yaml"),
            memospot_cwd: memospot_cwd.to_path_buf(),
            memospot_data: memospot_data.to_path_buf(),
        },
        active_server: ActiveServer {
            target: resolve_server_target(config_snapshot, effective_port),
            user_agent: resolve_user_agent(config_snapshot, app_version),
        },
        memos: effective_memos.clone(),
    }
}

/// Resolve the server target and the Memos binary for an effective
/// snapshot: the target from the snapshot port, converted to the
/// invalid-binary state for an unusable configured binary.
fn resolve_target_and_binary(
    config_snapshot: &Config,
    effective_memos: &Memos,
    memospot_data: &Path,
    memospot_cwd: &Path,
) -> Result<(PathBuf, ServerTarget), ResolveRuntimeError> {
    let user_paths = UserPaths::from_env(memospot_data.to_path_buf());
    let effective_port = effective_memos.port.unwrap_or_default();
    let server_target = resolve_server_target(config_snapshot, effective_port);
    match user_paths.memos_binary(effective_memos.binary_path.as_deref()) {
        MemosBinaryOutcome::Resolved(path) => Ok((path, server_target)),
        MemosBinaryOutcome::Unset => {
            let override_binary =
                crate::server_updater::updater_paths(memospot_data).active_binary;
            if crate::user_path::is_executable_file(&override_binary) {
                Ok((override_binary, server_target))
            } else {
                Ok((
                    find_bundled_memos(memospot_data, memospot_cwd)?,
                    server_target,
                ))
            }
        }
        MemosBinaryOutcome::Unusable(path) => Ok(invalid_binary_target(path, server_target)),
        MemosBinaryOutcome::Unresolved(configured) => Ok(invalid_binary_target(
            PathBuf::from(configured),
            server_target,
        )),
    }
}

/// Resolve only the database file for a Memos snapshot, without
/// resolving any binary. Crash recovery's drift gate uses this
/// when full runtime resolution fails solely because no binary
/// is findable (an adopt removed the override and the bundled
/// candidate is gone): restoring the paired backup recreates
/// the override, after which full resolution succeeds again.
pub(crate) fn resolved_database_file(
    memos: &Memos,
    memospot_data: &Path,
) -> Result<PathBuf, ResolveRuntimeError> {
    let user_paths = UserPaths::from_env(memospot_data.to_path_buf());
    let memos_data = match user_paths.memos_data(memos.data.as_deref()) {
        MemosDataOutcome::Default(path) | MemosDataOutcome::Resolved(path) => path,
        MemosDataOutcome::Invalid(path) => {
            return Err(ResolveRuntimeError::CustomMemosDataDirectory { path });
        }
    };
    check_database_files_writable(memos, &memos_data)?;
    Ok(database_file_path(memos, &memos_data))
}

/// The mode-named Memos database file under a data directory.
fn database_file_path(memos: &Memos, memos_data: &Path) -> PathBuf {
    let db_file = format!("memos_{}.db", memos.mode.as_deref().unwrap_or_default());
    memos_data.join(db_file)
}

/// The database file and its WAL/SHM siblings, in purge/check order.
fn database_files(memos: &Memos, memos_data: &Path) -> Vec<PathBuf> {
    let db_path = database_file_path(memos, memos_data);
    vec![
        db_path.with_extension("db"),
        db_path.with_extension("db-wal"),
        db_path.with_extension("db-shm"),
    ]
}

/// Whether these settings run the purgeable demo database.
fn is_demo(memos: &Memos) -> bool {
    memos.demo == Some(true) || memos.mode.as_deref() == Some("demo")
}

/// Remove existing demo database files.
///
/// Demo database is not handled by migrations and can prevent
/// Memos from starting if the schema is outdated. Returns the
/// first removal failure as an error and makes no presentation
/// decision: cold startup warns through the historical dialog and
/// continues, while the hot-restart funnel routes it into
/// rollback instead of starting the candidate over a demo
/// database it could not purge.
pub(crate) fn purge_demo_databases(memos: &Memos, memos_data: &Path) -> Result<(), String> {
    if !is_demo(memos) {
        return Ok(());
    }
    let mut failure: Option<String> = None;
    for file in database_files(memos, memos_data) {
        if !file.exists() {
            continue;
        }
        match std::fs::remove_file(&file) {
            Ok(_) => warn!(
                "Demo database \"{}\" removed.",
                file.file_name().unwrap_or_default().to_string_lossy()
            ),
            Err(e) => {
                failure.get_or_insert_with(|| e.to_string());
            }
        }
    }
    match failure {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

/// Ensure existing non-demo database files are writable.
///
/// Demo files are skipped: the purge owns them, at a sequencing
/// point resolution deliberately does not choose.
fn check_database_files_writable(
    memos: &Memos,
    memos_data: &Path,
) -> Result<(), ResolveRuntimeError> {
    if is_demo(memos) {
        return Ok(());
    }
    for file in database_files(memos, memos_data) {
        if !file.exists() {
            continue;
        }
        check_writable(&file).map_err(|error| {
            ResolveRuntimeError::DatabaseFileNotWritable {
                path: file.clone(),
                error: error.to_string(),
            }
        })?;
    }
    Ok(())
}

/// Report an unusable configured binary path, marking the managed target
/// invalid while preserving client-mode targets.
fn invalid_binary_target(
    path: PathBuf,
    server_target: ServerTarget,
) -> (PathBuf, ServerTarget) {
    if server_target.is_managed() {
        let target = ServerTarget::InvalidBinary {
            path: path.to_string_lossy().into_owned(),
        };
        (path, target)
    } else {
        (path, server_target)
    }
}

/// Locate the bundled-tier Memos server binary in fallback locations.
///
/// Look for Memos server binary in the following order:
/// 1. Development server-dist binary (debug builds only).
/// 2. Memospot current working directory.
/// 3. Memospot data directory.
/// 4. `%PROGRAMFILES%\Memospot` and `%PROGRAMDATA%\memos` (Windows).
/// 5. /Applications/Memospot.app/Contents/MacOS (macOS).
/// 6. /usr/bin, /usr/local/bin, ~/.local/bin (Linux).
///
/// This is the bundled tier only: resolution reaches it when no explicit
/// `binary_path` is configured and no executable override exists. The
/// server updater's adopt preflight calls it directly while an override
/// is still bound, to prove the bundled candidate before anything stops.
pub(crate) fn find_bundled_memos(
    memospot_data: &Path,
    memospot_cwd: &Path,
) -> Result<PathBuf, ResolveRuntimeError> {
    let resolver = PathResolver::from_env();

    #[cfg(debug_assertions)]
    {
        // cwd is target/debug/ on dev.
        let server_dist_dir = memospot_cwd
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("server-dist");

        let current_triple = env::var("TARGET_TRIPLE").unwrap_or_default();
        let binary = server_dist_dir.join(format!("memos-{current_triple}"));
        if binary.exists() {
            warn!("Using Memos server from {binary:?}");
            return Ok(binary);
        }
    }

    let mut search_paths: Vec<PathBuf> =
        Vec::from([memospot_cwd.to_path_buf(), memospot_data.to_path_buf()]);

    // Fall backs.
    match OS {
        "windows" => {
            if let Ok(program_files) = env::var("PROGRAMFILES") {
                search_paths.push(PathBuf::from(program_files).join("Memospot"));
            }
            if let Ok(program_data) = env::var("PROGRAMDATA") {
                search_paths.push(PathBuf::from(program_data).join("memos"));
            }
        }
        "macos" => {
            search_paths.push(PathBuf::from("/Applications/Memospot.app/Contents/MacOS"));
        }
        "linux" => {
            search_paths.push(PathBuf::from("/usr/bin"));
            search_paths.push(PathBuf::from("/usr/local/bin"));
            match resolver.expand_home("~/.local/bin") {
                Ok(path) => search_paths.push(path),
                Err(error) => warn!("failed to expand the local binary directory: {error}"),
            }
        }
        _ => {}
    };

    let binary_name = match OS {
        "windows" => "memos.exe",
        _ => "memos",
    };

    debug!("Looking for Memos server at: {search_paths:?}");
    for path in search_paths {
        let memos_path = path.join(binary_name);
        if memos_path.exists() && memos_path.is_file() {
            info!("Memos server found at: {}", memos_path.to_string_lossy());
            return Ok(memos_path);
        }
    }

    Err(ResolveRuntimeError::MemosBinaryNotFound)
}

#[cfg(test)]
mod tests;
