//! Whole-server operation legs shared by the server-updater
//! and backup-manager sessions: the budgeted readiness port,
//! stop-with-proof, hot-start preparation (probe, rebind,
//! persist, absorb), start + gate, paired-backup creation,
//! restart-of-the-old-snapshot, and the rollback-to-pair funnel.
//!
//! The seam is small on purpose: legs take the host ports
//! ([`WholeServerPorts`], no GitHub port) and a session through
//! the [`OperationSession`] trait, so neither session type
//! leaks into the legs. The operation-lock guard is claimed
//! once by each session's command entry and held for the whole
//! operation; legs never claim it.

mod rebind;
pub(crate) mod stop;

#[cfg(test)]
mod tests;

use crate::paired_backup::{
    BinaryOrigin, BinarySource, PairedBackupManifest, RestoreDestination, create_paired_backup,
    restore_paired_backup,
};
use crate::readiness::{self, ReadyError};
use crate::runtime_config::{AppState, RuntimeContext};
use crate::server_status::ServerStatus;
use crate::startup::{binary_origin, purge_demo_databases};
use crate::user_path::{BackupsDirOutcome, UserPaths};
use config::Config;
pub(crate) use rebind::{
    absorb_probed_baseline, persist_probed_port, probe_and_rebind, resolve_bound_runtime,
    start_and_gate,
};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
pub(crate) use stop::{StopLegError, stop_with_proof};
use ts_rs::TS;
use url::Url;

/// Budget for the post-swap readiness gate.
pub(crate) const READY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

/// Budgeted-gate seam for whole-server operations. Production
/// is [`ProductionBudgetedReady`]; tests script outcomes at
/// this system seam (network) like `server_restart`'s
/// `ReadyPort`.
pub(crate) trait BudgetedReadyPort<R: tauri::Runtime>: Send + Sync {
    // Why: every parameter is operation state the gate genuinely
    // needs; bundling them into a struct would widen the seam
    // without hiding complexity.
    #[allow(clippy::too_many_arguments)]
    fn await_ready_budgeted<'a>(
        &'a self,
        app: &'a tauri::AppHandle<R>,
        status: &'a ServerStatus,
        url: &'a Url,
        expected_tag: Option<&'a str>,
        budget: std::time::Duration,
        update_menu: bool,
        shutting_down: &'a std::sync::atomic::AtomicBool,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>>;
}

pub(crate) struct ProductionBudgetedReady;

impl<R: tauri::Runtime> BudgetedReadyPort<R> for ProductionBudgetedReady {
    fn await_ready_budgeted<'a>(
        &'a self,
        app: &'a tauri::AppHandle<R>,
        status: &'a ServerStatus,
        url: &'a Url,
        expected_tag: Option<&'a str>,
        budget: std::time::Duration,
        update_menu: bool,
        shutting_down: &'a std::sync::atomic::AtomicBool,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>> {
        Box::pin(readiness::await_ready_budgeted(
            app,
            status,
            url,
            expected_tag,
            budget,
            update_menu,
            shutting_down,
        ))
    }
}

/// Host seams every whole-server operation shares. Owned trait
/// objects so an operation can move its ports into its spawned
/// task.
pub(crate) struct WholeServerPorts<R: tauri::Runtime> {
    pub ready: std::sync::Arc<dyn BudgetedReadyPort<R>>,
    pub probe_port: std::sync::Arc<dyn Fn(u16) -> Option<u16> + Send + Sync>,
    pub is_debug: bool,
}

/// The leg-level phase the shared legs report. Each session
/// maps these onto its own phase enum for display; the legs
/// never name a session type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LegPhase {
    Stopping,
    BackingUp,
    RollingBack,
    Starting,
    HealthChecking,
}

/// What the shared legs need from an operation session:
/// cancellation (paired with the app shutdown flag by
/// [`cancel_requested`]), log lines, and leg-phase reports.
/// Terminal-state recording stays with each session module.
pub(crate) trait OperationSession: Send + Sync {
    fn is_cancelled(&self) -> bool;
    fn log(&self, line: String);
    fn set_leg_phase(&self, phase: LegPhase);
}

/// Cancellation observed from the session token or shutdown.
pub(crate) fn cancel_requested(state: &AppState, session: &dyn OperationSession) -> bool {
    session.is_cancelled() || state.is_shutting_down()
}

/// Whether a configuration snapshot sets an explicit binary
/// path (blank counts as unset).
pub(crate) fn config_binary_path_is_set(config: &Config) -> bool {
    !config
        .memos
        .binary_path
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
}

/// Whether the current configuration sets an explicit binary path.
pub(crate) fn binary_path_is_set(state: &AppState) -> bool {
    config_binary_path_is_set(&state.config.snapshot().current)
}

/// Where paired backups live for the current configuration.
pub(crate) fn backups_dir_for(state: &AppState, memospot_data: &Path) -> PathBuf {
    let configured = state
        .config
        .snapshot()
        .current
        .memospot
        .backups
        .path
        .clone();
    match UserPaths::from_env(memospot_data.to_path_buf()).backups_dir(configured.as_deref()) {
        BackupsDirOutcome::Default(path) | BackupsDirOutcome::Resolved(path) => path,
    }
}

/// Where the running version came from, for screens that label
/// the current server.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionSource {
    Runtime,
    OverrideRecord,
    Unknown,
}

/// Current Memos version: runtime-reported first, then the
/// override install record, else unknown.
///
/// Both sources are provenance-gated to the bound binary: the
/// runtime report belongs to the bound target only while it is
/// managed, and the override record describes the bound binary
/// only when the bound origin actually is the override on a
/// managed target. An
/// explicit-path or bundled-bound server with a stale record
/// lying around (or a broken override whose record outlived the
/// fallthrough to the bundled binary) must report unknown here
/// rather than lend the dead override's tag to an unrelated tier.
pub(crate) async fn current_version(
    state: &AppState,
    paths: &crate::server_updater::journal::UpdaterPaths,
) -> (Option<String>, VersionSource) {
    let bound = state.runtime_snapshot();
    // The runtime-reported version belongs to the BOUND target:
    // after a remote→local saved switch it is the remote
    // server's version and must never label a local backup.
    if bound.active_server.target.is_managed()
        && let Some(version) = state.server_status.version()
    {
        return (Some(version), VersionSource::Runtime);
    }
    let origin = binary_origin(
        &bound.paths.memos_bin,
        bound.memos.binary_path.as_deref(),
        &bound.paths.memospot_data,
    );
    if origin != BinaryOrigin::Override
        || !bound.active_server.target.is_managed()
        || !crate::user_path::is_executable_file(&paths.active_binary)
    {
        return (None, VersionSource::Unknown);
    }
    match crate::server_updater::journal::read_active_record(paths).await {
        Some(record) if !record.tag.is_empty() => {
            (Some(record.tag), VersionSource::OverrideRecord)
        }
        _ => (None, VersionSource::Unknown),
    }
}

fn runtime_url(runtime: &RuntimeContext) -> Result<Url, String> {
    runtime
        .active_server
        .target
        .url()
        .and_then(|url| Url::parse(url).ok())
        .ok_or_else(|| "resolved server target has no URL".to_string())
}

/// Restart the snapshot that is currently bound (pre-backup
/// aborts never rebound), when a server was running before the
/// stop. Demo purge is best-effort here: the old server was
/// already serving that database.
pub(crate) async fn restart_old_snapshot<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &dyn OperationSession,
    ports: &WholeServerPorts<R>,
    baseline_config: &Config,
    expected_tag: Option<&str>,
    was_running: bool,
) -> Result<String, String> {
    let runtime = state.runtime_snapshot();
    if !runtime.active_server.target.is_managed() {
        // Bound-remote with a saved local config: no local server
        // was bound (the stop leg only resolved any recorded
        // process), so there is nothing to restart — the abort
        // already restored the previous state.
        session.log("previous target is not managed; nothing to restart".to_string());
        return Ok(String::new());
    }
    if !was_running {
        session.log("previous server was not running; nothing to restart".to_string());
        return Ok(String::new());
    }
    if let Err(error) = purge_demo_databases(&runtime.memos, &runtime.paths.memos_data) {
        session.log(format!("demo database purge before restart: {error}"));
    }
    session.set_leg_phase(LegPhase::Starting);
    state
        .managed_memos_server
        .start(baseline_config)
        .await
        .map_err(|error| error.to_string())?;
    // A stale recorded spawn failure would instantly win the
    // gate's race below (mirrors server_restart's post-start clear).
    state.server_status.clear_spawn_failure();
    let url = runtime_url(&runtime)?;
    session.set_leg_phase(LegPhase::HealthChecking);
    match ports
        .ready
        .await_ready_budgeted(
            app,
            &state.server_status,
            &url,
            expected_tag,
            READY_BUDGET,
            !state.is_shutting_down(),
            &state.shutting_down,
        )
        .await
    {
        Ok(reported) => Ok(reported),
        Err(detail) => {
            // Never leave the spawned-but-unready old server
            // running unattended after an abort.
            let _ = state.managed_memos_server.stop_for_restart().await;
            Err(detail.to_string())
        }
    }
}

/// Resolve a config snapshot's database/binary/target without
/// probing or rebinding. Shared by drift checks and pre-stop
/// gates, which must prove the snapshot an operation rebinds
/// from names the same database a backup captured.
pub(crate) fn resolve_config_paths(
    state: &AppState,
    config_snapshot: &Config,
    is_debug: bool,
    app_version: &str,
) -> Result<(PathBuf, PathBuf, bool), String> {
    resolve_config_paths_typed(state, config_snapshot, is_debug, app_version)
        .map_err(|error| error.to_string())
}

/// Typed variant of [`resolve_config_paths`]: callers that must
/// distinguish a missing binary from other resolution failures
/// (recovery's database-only drift fallback) match on the
/// [`crate::startup::ResolveRuntimeError`] variant instead of
/// guessing from message text.
pub(crate) fn resolve_config_paths_typed(
    state: &AppState,
    config_snapshot: &Config,
    is_debug: bool,
    app_version: &str,
) -> Result<(PathBuf, PathBuf, bool), crate::startup::ResolveRuntimeError> {
    let bound = state.runtime_snapshot();
    let effective = crate::server_restart::effective_snapshot(config_snapshot, is_debug);
    let resolved = crate::startup::resolve_runtime(
        &effective,
        &bound.paths.memospot_data,
        &bound.paths.memospot_cwd,
        app_version,
        is_debug,
    )?;
    Ok((
        resolved.paths.memos_db_file.clone(),
        resolved.paths.memos_bin.clone(),
        resolved.active_server.target.is_managed(),
    ))
}

/// Create a paired backup of the given runtime's pair: binary
/// origin/source from the active install record, mode from the
/// runtime's database mode.
pub(crate) async fn create_backup(
    session: &dyn OperationSession,
    old_runtime: &RuntimeContext,
    backups_dir: &Path,
    from_version: Option<String>,
    to_version: Option<String>,
) -> Result<PairedBackupManifest, crate::paired_backup::BackupError> {
    session.set_leg_phase(LegPhase::BackingUp);
    let paths = crate::server_updater::journal::updater_paths(&old_runtime.paths.memospot_data);
    let origin = binary_origin(
        &old_runtime.paths.memos_bin,
        old_runtime.memos.binary_path.as_deref(),
        &old_runtime.paths.memospot_data,
    );
    let binary_source = if origin == BinaryOrigin::Override {
        match crate::server_updater::journal::read_active_record(&paths).await {
            Some(record) => BinarySource {
                repo: Some(record.source_repo),
                asset: Some(record.asset_name),
            },
            None => BinarySource::default(),
        }
    } else {
        BinarySource::default()
    };
    let mode = old_runtime
        .memos
        .mode
        .clone()
        .filter(|mode| !mode.trim().is_empty())
        .unwrap_or_else(|| {
            if old_runtime.memos.demo == Some(true) {
                "demo".to_string()
            } else {
                "prod".to_string()
            }
        });
    create_paired_backup(&crate::paired_backup::CreatePairedBackup {
        backups_dir: backups_dir.to_path_buf(),
        database_path: old_runtime.paths.memos_db_file.clone(),
        binary_path: old_runtime.paths.memos_bin.clone(),
        dist_source: crate::managed_server::effective_dist_dir(old_runtime),
        mode,
        from_version,
        to_version,
        binary_origin: origin,
        binary_source,
    })
    .await
}

/// Rewrite `active.json` from a restored pair's manifest. The
/// manifest is authoritative: a bundled-origin backup's empty
/// source stays empty rather than inheriting the failed
/// target's coordinates from the journal.
pub(crate) async fn rewrite_active_from_manifest(
    paths: &crate::server_updater::journal::UpdaterPaths,
    manifest: &PairedBackupManifest,
) -> Result<(), crate::server_updater::journal::JournalError> {
    let record = crate::server_updater::journal::ActiveRecord {
        tag: manifest.from_version.clone().unwrap_or_default(),
        source_repo: manifest.binary_source.repo.clone().unwrap_or_default(),
        asset_name: manifest.binary_source.asset.clone().unwrap_or_default(),
        binary_sha256: manifest.binary.sha256.clone(),
        installed_at: jiff::Timestamp::now().to_string(),
        origin: crate::server_updater::journal::ActiveOrigin::PairedRollback,
    };
    crate::server_updater::journal::write_active_record(paths, &record).await
}

/// Inputs for the rollback-to-pair funnel. Callers that need a
/// durable `rolling_back` marker before the first mutation
/// write it themselves before calling; the funnel's own phase
/// write is best-effort.
pub(crate) struct RollbackContext {
    pub journal: crate::server_updater::journal::Journal,
    pub backup_dir: PathBuf,
    pub install_start_config: Config,
}

/// The rollback funnel shared by install failures, manual
/// rollback, and journal recovery: journal → `rolling_back`,
/// stop with proof, restore the pair, rebind the operation-start
/// snapshot, start + gate, rewrite `active.json`, delete the
/// journal. Any leg failure after the stop is critical with the
/// journal retained for the recovery retry.
pub(crate) async fn rollback_to_pair<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &dyn OperationSession,
    ports: &WholeServerPorts<R>,
    context: &RollbackContext,
) -> Result<PairedBackupManifest, String> {
    let paths = crate::server_updater::journal::updater_paths(
        &state.runtime_snapshot().paths.memospot_data,
    );
    session.set_leg_phase(LegPhase::RollingBack);

    let mut journal = context.journal.clone();
    journal.phase = crate::server_updater::journal::JournalPhase::RollingBack;
    if let Err(error) = crate::server_updater::journal::write_journal(&paths, &journal).await {
        session.log(format!("journal update failed (continuing): {error}"));
    }

    let (proof, _) = stop_with_proof(
        state,
        session,
        &context.journal.database_file,
        LegPhase::RollingBack,
    )
    .await
    .map_err(|error| format!("could not stop the server to roll back: {error}"))?;
    let manifest = restore_paired_backup(
        &context.backup_dir,
        &RestoreDestination {
            database_path: context.journal.database_file.clone(),
            override_binary_path: paths.active_binary.clone(),
            override_dist_path: paths.active_dist.clone(),
        },
        proof,
    )
    .await
    .map_err(|error| format!("rollback restore failed: {error}"))?;

    // Base the rollback rebind on the live current port: an
    // earlier rebind in this same operation may already have
    // persisted a probed port over the install-start snapshot's
    // port, and persisting against that stale expectation would
    // silently no-op, leaving current config, runtime, and
    // baseline on three different ports.
    let mut rollback_config = context.install_start_config.clone();
    rollback_config.memos.port = state.config.snapshot().current.memos.port;
    let runtime = probe_and_rebind(app, state, ports, &rollback_config)
        .await
        .map_err(|error| format!("rollback rebind failed: {error}"))?;

    // The restored pair must be the database actually served:
    // a rebind resolving elsewhere (saved-config divergence)
    // fails critical with the journal retained instead of
    // starting the restored binary on a different database.
    if !crate::startup::same_path(&runtime.paths.memos_db_file, &context.journal.database_file)
    {
        return Err(format!(
            "rollback rebind resolved {} instead of the restored database {}",
            runtime.paths.memos_db_file.display(),
            context.journal.database_file.display()
        ));
    }

    // Keep the journal's bound port truthful for a crash from here.
    journal.port = runtime.memos.port.unwrap_or_default();
    let _ = crate::server_updater::journal::write_journal(&paths, &journal).await;

    let baseline = (*state.config.restart_baseline_snapshot()).clone();
    if let Err(detail) = start_and_gate(
        app,
        state,
        session,
        ports,
        &runtime,
        &baseline,
        manifest.from_version.as_deref(),
        false,
        (LegPhase::RollingBack, LegPhase::RollingBack),
    )
    .await
    {
        let _ = state.managed_memos_server.stop_for_restart().await;
        return Err(format!(
            "{detail}; the restored server did not become ready"
        ));
    }

    // The probed port was persisted into current config during
    // rebind; absorb it like the install leg so the next save
    // does not spuriously report restart-required.
    absorb_probed_baseline(
        state,
        ports.is_debug,
        &context.install_start_config,
        &runtime,
    )
    .await;

    // The restored server is serving from here: reconnect
    // main windows even when the record/journal tail fails,
    // mirroring the manager restore tails.
    if let Err(error) = rewrite_active_from_manifest(&paths, &manifest).await {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return Err(format!("could not rewrite the active record: {error}"));
    }
    if let Err(error) = crate::server_updater::journal::delete_journal(&paths).await {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return Err(format!("could not delete the install journal: {error}"));
    }
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    Ok(manifest)
}
