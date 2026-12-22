//! Shared commit legs for install, manual rollback, and journal
//! recovery: blockers, the stop-with-proof sequence, paired
//! backup creation, the staged swap, wholesale rebind + start +
//! budgeted gate, and the rollback-to-pair funnel. The
//! orchestrators in `install` and `recovery` stay thin over these
//! legs; sequencing mirrors `server_restart`'s proven funnel.

#[cfg(test)]
mod tests;

mod rebind;
mod stop;
mod swap;

use super::github::GitHubPort;
use super::journal::{
    ActiveOrigin, ActiveRecord, Journal, JournalError, UpdaterPaths, read_active_record,
    updater_paths, write_active_record, write_journal,
};
use super::session::{OperationPhase, ServerUpdaterSession};
use crate::paired_backup::paired_backup_dir;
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
    persist_probed_port, probe_and_rebind, resolve_bound_runtime, start_and_gate,
};
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
pub(crate) use stop::{StopLegError, stop_with_proof};
pub(crate) use swap::swap_staged;
use ts_rs::TS;
use url::Url;

/// Budget for the post-swap readiness gate.
pub(crate) const READY_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

/// Budgeted-gate seam for swap operations. Production is
/// [`ProductionBudgetedReady`]; tests script outcomes at this
/// system seam (network) like `server_restart`'s `ReadyPort`.
pub(crate) trait BudgetedReadyPort<R: tauri::Runtime>: Send + Sync {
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

/// Host seams every swap operation shares. Owned trait objects
/// so an operation can move its ports into its spawned task.
pub(crate) struct OperationPorts<R: tauri::Runtime> {
    pub github: std::sync::Arc<dyn GitHubPort>,
    pub ready: std::sync::Arc<dyn BudgetedReadyPort<R>>,
    pub probe_port: std::sync::Arc<dyn Fn(u16) -> Option<u16> + Send + Sync>,
    pub is_debug: bool,
}

/// Why a whole-server swap is refused before anything stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Blocker {
    BinaryPathSet,
    RemoteTarget,
    RecoveryRequired,
}

impl std::fmt::Display for Blocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BinaryPathSet => write!(
                f,
                "a custom Memos binary path is configured; clear it in Settings to use the built-in updater"
            ),
            Self::RemoteTarget => write!(
                f,
                "a remote Memos server is configured; the local server cannot be updated"
            ),
            Self::RecoveryRequired => {
                write!(f, "Memos server recovery is required before this operation")
            }
        }
    }
}

/// Whether the current configuration sets an explicit binary path.
pub(crate) fn binary_path_is_set(state: &AppState) -> bool {
    !state
        .config
        .snapshot()
        .current
        .memos
        .binary_path
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
}

/// Whole-swap blockers against the current configuration and the
/// bound snapshot. Pure check: safe to re-run at every boundary.
///
/// The remote-target check reads the SAVED configuration's local
/// intent, not the bound runtime target: a remote switch saved
/// without an app restart leaves the bound snapshot managed, and
/// the commit legs (which re-resolve from the saved config) would
/// otherwise stop the server before discovering the flip.
pub(crate) fn check_blockers(state: &AppState) -> Result<(), Blocker> {
    if binary_path_is_set(state) {
        return Err(Blocker::BinaryPathSet);
    }
    let current = state.config.snapshot().current;
    if !crate::runtime_config::store::is_local_intended(&current) {
        return Err(Blocker::RemoteTarget);
    }
    if state.is_server_recovery_required() {
        return Err(Blocker::RecoveryRequired);
    }
    Ok(())
}

/// Cancellation observed from the session token or shutdown.
pub(crate) fn cancel_requested(state: &AppState, session: &ServerUpdaterSession) -> bool {
    session.is_cancelled() || state.is_shutting_down()
}

/// Record a terminal failure on the session with its log line.
pub(crate) fn fail_session(session: &ServerUpdaterSession, error: impl Into<String>) {
    let error = error.into();
    session.log(error.clone());
    session.fail(error);
}

/// Record a terminal critical state. A retained journal also
/// raises the recovery-required flag so hot restart/apply stay
/// refused and the recovery retry is the way forward.
pub(crate) fn critical_session(
    state: &AppState,
    session: &ServerUpdaterSession,
    error: impl Into<String>,
    journal_retained: bool,
) {
    let error = error.into();
    session.log(error.clone());
    if journal_retained {
        state.set_server_recovery_required(true);
    }
    session.critical(error);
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

/// Where the running version came from, for the screen's
/// current-server card.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionSource {
    Runtime,
    OverrideRecord,
    Unknown,
}

/// Current Memos version: runtime-reported first, then the
/// override install record, else unknown.
pub(crate) async fn current_version(
    state: &AppState,
    paths: &UpdaterPaths,
) -> (Option<String>, VersionSource) {
    // The runtime-reported version belongs to the BOUND target:
    // after a remote→local saved switch it is the remote
    // server's version and must never label a local backup.
    if state.runtime_snapshot().active_server.target.is_managed()
        && let Some(version) = state.server_status.version()
    {
        return (Some(version), VersionSource::Runtime);
    }
    match read_active_record(paths).await {
        Some(record) if !record.tag.is_empty() => {
            (Some(record.tag), VersionSource::OverrideRecord)
        }
        _ => (None, VersionSource::Unknown),
    }
}

/// Restart the snapshot that is currently bound (pre-backup
/// aborts never rebound). Demo purge is best-effort here: the
/// old server was already serving that database.
pub(crate) async fn restart_old_snapshot<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    baseline_config: &Config,
    expected_tag: Option<&str>,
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
    if let Err(error) = purge_demo_databases(&runtime.memos, &runtime.paths.memos_data) {
        session.log(format!("demo database purge before restart: {error}"));
    }
    session.set_phase(OperationPhase::Starting);
    state
        .managed_memos_server
        .start(baseline_config)
        .await
        .map_err(|error| error.to_string())?;
    // A stale recorded spawn failure would instantly win the
    // gate's race below (mirrors server_restart's post-start clear).
    state.server_status.clear_spawn_failure();
    let url = runtime_url(&runtime)?;
    session.set_phase(OperationPhase::HealthChecking);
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
/// probing or rebinding. Shared by drift checks and the install
/// pre-stop gate, which must prove the snapshot the commit legs
/// rebind from names the same database the backup captured.
pub(crate) fn resolve_config_paths(
    state: &AppState,
    config_snapshot: &Config,
    is_debug: bool,
    app_version: &str,
) -> Result<(PathBuf, PathBuf, bool), String> {
    let bound = state.runtime_snapshot();
    let effective = crate::server_restart::effective_snapshot(config_snapshot, is_debug);
    let resolved = crate::startup::resolve_runtime(
        &effective,
        &bound.paths.memospot_data,
        &bound.paths.memospot_cwd,
        app_version,
        is_debug,
    )
    .map_err(|error| error.to_string())?;
    Ok((
        resolved.paths.memos_db_file.clone(),
        resolved.paths.memos_bin.clone(),
        resolved.active_server.target.is_managed(),
    ))
}

fn runtime_url(runtime: &RuntimeContext) -> Result<Url, String> {
    runtime
        .active_server
        .target
        .url()
        .and_then(|url| Url::parse(url).ok())
        .ok_or_else(|| "resolved server target has no URL".to_string())
}

/// Create the mandatory paired backup of the running pair.
pub(crate) async fn create_backup(
    session: &ServerUpdaterSession,
    old_runtime: &RuntimeContext,
    backups_dir: &Path,
    from_version: Option<String>,
    to_version: &str,
) -> Result<PairedBackupManifest, crate::paired_backup::BackupError> {
    session.set_phase(OperationPhase::BackingUp);
    let paths = updater_paths(&old_runtime.paths.memospot_data);
    let origin = binary_origin(
        &old_runtime.paths.memos_bin,
        old_runtime.memos.binary_path.as_deref(),
        &old_runtime.paths.memospot_data,
    );
    let binary_source = if origin == BinaryOrigin::Override {
        match read_active_record(&paths).await {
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
        to_version: Some(to_version.to_string()),
        binary_origin: origin,
        binary_source,
    })
    .await
}

/// Inputs for the rollback-to-pair funnel. Callers that need a
/// durable `rolling_back` marker before the first mutation
/// (manual rollback) write it themselves before calling; the
/// funnel's own phase write is best-effort.
pub(crate) struct RollbackContext {
    pub journal: Journal,
    pub backup_dir: PathBuf,
    pub install_start_config: Config,
}

/// Rewrite `active.json` from a restored pair's manifest. The
/// manifest is authoritative: a bundled-origin backup's empty
/// source stays empty rather than inheriting the failed
/// target's coordinates from the journal.
pub(crate) async fn rewrite_active_from_manifest(
    paths: &UpdaterPaths,
    manifest: &PairedBackupManifest,
) -> Result<(), JournalError> {
    let record = ActiveRecord {
        tag: manifest.from_version.clone().unwrap_or_default(),
        source_repo: manifest.binary_source.repo.clone().unwrap_or_default(),
        asset_name: manifest.binary_source.asset.clone().unwrap_or_default(),
        binary_sha256: manifest.binary.sha256.clone(),
        installed_at: jiff::Timestamp::now().to_string(),
        origin: ActiveOrigin::PairedRollback,
    };
    write_active_record(paths, &record).await
}

/// The rollback funnel shared by install failures, manual
/// rollback, and journal recovery: journal → `rolling_back`,
/// stop with proof, restore the pair, rebind the install-start
/// snapshot, start + gate, rewrite `active.json`, delete the
/// journal. Any leg failure after the stop is critical with the
/// journal retained for the recovery retry.
pub(crate) async fn rollback_to_pair<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    context: &RollbackContext,
) -> Result<PairedBackupManifest, String> {
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    session.set_phase(OperationPhase::RollingBack);

    let mut journal = context.journal.clone();
    journal.phase = crate::server_updater::journal::JournalPhase::RollingBack;
    if let Err(error) = write_journal(&paths, &journal).await {
        session.log(format!("journal update failed (continuing): {error}"));
    }

    let proof = stop_with_proof(
        state,
        session,
        &context.journal.database_file,
        OperationPhase::RollingBack,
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

    let runtime = probe_and_rebind(app, state, ports, &context.install_start_config)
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
    let _ = write_journal(&paths, &journal).await;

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
        (OperationPhase::RollingBack, OperationPhase::RollingBack),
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
    if !ports.is_debug {
        let mut applied = context.install_start_config.clone();
        if let Some(port) = runtime.memos.port {
            applied.memos.port = Some(port);
        }
        state.config.absorb_hot_restart_baseline(&applied).await;
    }

    rewrite_active_from_manifest(&paths, &manifest)
        .await
        .map_err(|error| format!("could not rewrite the active record: {error}"))?;
    crate::server_updater::journal::delete_journal(&paths)
        .await
        .map_err(|error| format!("could not delete the install journal: {error}"))?;
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    Ok(manifest)
}

/// Post-journal commit failure funnel: restore the paired backup
/// and report the rolled-back state, or land critical with the
/// journal retained for the recovery retry.
pub(crate) async fn rollback_funnel<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    journal: Option<Journal>,
    install_start_config: &Config,
    detail: String,
) {
    let Some(journal) = journal else {
        fail_session(session, detail);
        return;
    };
    let context = RollbackContext {
        backup_dir: paired_backup_dir(&journal.backups_dir, &journal.backup_id),
        journal,
        install_start_config: install_start_config.clone(),
    };
    match Box::pin(rollback_to_pair(app, state, session, ports, &context)).await {
        Ok(manifest) => {
            session.log(format!(
                "rolled back to {}",
                manifest
                    .from_version
                    .as_deref()
                    .unwrap_or("previous version")
            ));
            session.rolled_back(
                format!(
                    "{detail}; the previous Memos server and database \
                     were restored. Data written after the pre-update \
                     backup was taken has been lost."
                ),
                manifest.from_version.clone(),
            );
        }
        Err(critical_detail) => critical_session(state, session, critical_detail, true),
    }
}
