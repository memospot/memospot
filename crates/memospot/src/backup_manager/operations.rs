//! Backup-manager operations, shared preamble and funnel.
//!
//! Manual create, undoable paired restore, database-only
//! restore, per-entry verify, and delete live in the child
//! modules; this root owns the snapshot capture, gates, and
//! the restore spine both restores share (stop → safety
//! backup → journal → cancel funnel → rebind → start/gate →
//! absorb). Every operation runs under the caller's
//! operation-lock guard and records its outcome on the manager
//! session; whole-server legs come from `crate::whole_server`.
//!
//! Restore safety contract: after the stop, a safety paired
//! backup is captured and the install journal names the target
//! pair plus `safety_backup_id` before any restore mutation.
//! Any post-commit failure funnels back to the safety pair
//! under a journal rewritten to name it, so a crash anywhere
//! in the funnel recovers the safety pair — never a torn
//! target.

#[cfg(test)]
mod tests;

pub(crate) mod create;
pub(crate) mod restore_database;
pub(crate) mod restore_paired;
pub(crate) mod verify_delete;

pub(crate) use create::run_create_body;
pub(crate) use restore_database::run_restore_database_body;
pub(crate) use restore_paired::run_restore_paired_body;
pub(crate) use verify_delete::{run_delete_body, run_verify_body};

use super::listing::{ListedBackup, list_backups_unified, resolve_listed};
use super::session::BackupManagerSession;
use crate::paired_backup::{PairedBackupManifest, StoppedProof, paired_backup_dir};
use crate::runtime_config::{AppState, RuntimeContext, ServerSpawnFailure};
use crate::server_updater::journal::{
    Journal, JournalRead, UpdaterPaths, read_journal, rolling_back_journal, updater_paths,
    write_journal,
};
use crate::whole_server::{
    LegPhase, RollbackContext, StopLegError, WholeServerPorts, absorb_probed_baseline,
    backups_dir_for, cancel_requested, create_backup, current_version, probe_and_rebind,
    restart_old_snapshot, rollback_to_pair, start_and_gate, stop_with_proof,
};
use config::Config;
use std::path::{Path, PathBuf};

fn fail_session(session: &BackupManagerSession, error: impl Into<String>) {
    let error = error.into();
    session.log(error.clone());
    session.fail(error);
}

fn critical_session(
    state: &AppState,
    session: &BackupManagerSession,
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

/// Snapshots captured once at operation entry: every resolution
/// below uses these, never live configuration.
struct OpContext {
    op_config: Config,
    bound: RuntimeContext,
    baseline: Config,
    paths: UpdaterPaths,
    backups_dir: PathBuf,
    op_db: PathBuf,
    op_bin: PathBuf,
    op_managed: bool,
    version: Option<String>,
}

async fn capture<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    is_debug: bool,
) -> Result<OpContext, String> {
    let bound = state.runtime_snapshot();
    let op_config: Config = (*state.config.snapshot().current).clone();
    let baseline: Config = (*state.config.restart_baseline_snapshot()).clone();
    let paths = updater_paths(&bound.paths.memospot_data);
    let backups_dir = backups_dir_for(state, &bound.paths.memospot_data);
    let (op_db, op_bin, op_managed) = crate::whole_server::resolve_config_paths(
        state,
        &op_config,
        is_debug,
        &app.package_info().version.to_string(),
    )?;
    let (version, _) = current_version(state, &paths).await;
    Ok(OpContext {
        op_config,
        bound,
        baseline,
        paths,
        backups_dir,
        op_db,
        op_bin,
        op_managed,
        version,
    })
}

fn not_managed_reason(op_config: &Config) -> String {
    if !crate::runtime_config::store::is_local_intended(op_config) {
        "a remote Memos server is configured; backup operations need the managed server"
            .to_string()
    } else {
        "the resolved Memos server target is not managed; backup operations need the managed server"
            .to_string()
    }
}

/// Refusal when the BOUND runtime target is remote or
/// otherwise not managed (a saved-local switch not yet applied
/// by an app restart still counts: the state snapshot disables
/// mutations then, and the backend gates must agree with it).
pub(crate) fn bound_mutation_refusal(state: &AppState) -> Option<String> {
    let target = &state.runtime_snapshot().active_server.target;
    if matches!(target, crate::remote::ServerTarget::Remote { .. }) {
        Some(
            "a remote Memos server is configured; backup operations need the managed server"
                .to_string(),
        )
    } else if !target.is_managed() {
        Some(
            "the resolved Memos server target is not managed; backup operations need the managed server"
                .to_string(),
        )
    } else {
        None
    }
}

fn check_mutation_gates(state: &AppState, ctx: &OpContext) -> Result<(), String> {
    if state.is_server_recovery_required() {
        return Err("Memos server recovery is required before this operation; \
             complete recovery from the server updater first"
            .to_string());
    }
    if let Some(reason) = bound_mutation_refusal(state) {
        return Err(reason);
    }
    if !ctx.op_managed {
        return Err(not_managed_reason(&ctx.op_config));
    }
    Ok(())
}

/// The operation snapshot, the bound runtime, and any restore
/// target must name one database before anything stops.
fn pin_bound_db(ctx: &OpContext) -> Result<(), String> {
    if crate::startup::same_path(&ctx.bound.paths.memos_db_file, &ctx.op_db) {
        Ok(())
    } else {
        Err(format!(
            "saved Memos settings resolve to a different database ({} instead of {}); \
             restart Memospot or fix Settings before managing backups",
            ctx.op_db.display(),
            ctx.bound.paths.memos_db_file.display()
        ))
    }
}

/// The operation snapshot must also resolve to the binary the
/// bound runtime is serving: create backs up the bound pair
/// and then rebinds from the snapshot, so a saved-but-unapplied
/// binary switch would swap the binary under the version gate
/// and strand the server. Refused pre-stop, naming both paths.
fn pin_bound_binary(ctx: &OpContext) -> Result<(), String> {
    if crate::startup::same_path(&ctx.bound.paths.memos_bin, &ctx.op_bin) {
        Ok(())
    } else {
        Err(format!(
            "saved Memos settings resolve to a different Memos binary ({} instead of {}); \
             restart Memospot or fix Settings before managing backups",
            ctx.op_bin.display(),
            ctx.bound.paths.memos_bin.display()
        ))
    }
}

pub(crate) async fn journal_ids(ctx_paths: &UpdaterPaths) -> Vec<(String, Option<String>)> {
    match read_journal(ctx_paths).await {
        JournalRead::Present(journal) => {
            vec![(journal.backup_id.clone(), journal.safety_backup_id.clone())]
        }
        _ => Vec::new(),
    }
}

async fn resolve_entry(ctx: &OpContext, backup_id: &str) -> Result<ListedBackup, String> {
    let listed = list_backups_unified(&ctx.backups_dir, &journal_ids(&ctx.paths).await).await?;
    resolve_listed(&listed, backup_id)
        .cloned()
        .ok_or_else(|| format!("backup {backup_id} no longer exists; refresh the list"))
}

async fn ensure_no_journal(ctx: &OpContext) -> Result<(), String> {
    match read_journal(&ctx.paths).await {
        JournalRead::Missing => Ok(()),
        _ => Err(
            "an install journal is present; recovery is required before restoring".to_string(),
        ),
    }
}

async fn restart_old<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    was_running: bool,
) -> Result<String, String> {
    let reported = restart_old_snapshot(
        app,
        state,
        session,
        ports,
        &ctx.baseline,
        ctx.version.as_deref(),
        was_running,
    )
    .await;
    // A restarted server must reconnect main windows onto it
    // (possibly a rebound port), exactly like the success
    // paths — abort restarts are no exception.
    if reported.is_ok() {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    }
    reported
}

enum AbortOutcome {
    Cancelled,
    Failed(String),
    Critical(String),
}

/// Cancel-after-stop for restores: capture the safety backup,
/// then restart the old snapshot when a server was running.
async fn abort_after_stop<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    was_running: bool,
) -> AbortOutcome {
    match create_backup(
        session,
        &ctx.bound,
        &ctx.backups_dir,
        ctx.version.clone(),
        ctx.version.clone(),
    )
    .await
    {
        Ok(safety) => {
            session.log(format!("safety backup {}", safety.backup_id));
            match restart_old(app, state, session, ports, ctx, was_running).await {
                Ok(_) => AbortOutcome::Cancelled,
                Err(error) => AbortOutcome::Critical(error),
            }
        }
        Err(error) => match restart_old(app, state, session, ports, ctx, was_running).await {
            Ok(_) => AbortOutcome::Failed(format!(
                "safety backup failed ({error}); the previous server state was restored"
            )),
            Err(restart_error) => AbortOutcome::Critical(format!(
                "safety backup failed ({error}); restarting the previous server failed: {restart_error}"
            )),
        },
    }
}

fn apply_abort(state: &AppState, session: &BackupManagerSession, outcome: AbortOutcome) {
    match outcome {
        AbortOutcome::Cancelled => session.cancelled(),
        AbortOutcome::Failed(detail) => fail_session(session, detail),
        AbortOutcome::Critical(detail) => critical_session(state, session, detail, false),
    }
}

/// Stop-leg failure mapping shared by create and both restores,
/// mirroring the install funnel: a checkpoint that never
/// verified restarts the old snapshot (the server did stop);
/// an unresolved stop is critical with no journal involved.
async fn stop_or_report<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    stop: Result<(StoppedProof, bool), StopLegError>,
) -> Option<(StoppedProof, bool)> {
    match stop {
        Ok(pair) => Some(pair),
        Err(StopLegError::CheckpointFailed(detail)) => {
            match restart_old(app, state, session, ports, ctx, true).await {
                Ok(_) => fail_session(
                    session,
                    format!("{detail}; the previous server state was restored"),
                ),
                Err(restart_error) => critical_session(
                    state,
                    session,
                    format!("{detail}; restarting the previous server failed: {restart_error}"),
                    false,
                ),
            }
            None
        }
        Err(StopLegError::Critical(detail)) => {
            critical_session(state, session, detail, false);
            None
        }
    }
}

/// Failure funnel back to the safety pair. The journal is
/// first rewritten to name the safety pair (a required write,
/// so a crash from here recovers safety), then the shared
/// rollback funnel restores it wholesale. A failed rewrite
/// still attempts the live rollback (it deletes the journal
/// on success); only if the funnel also fails does the
/// retained journal — still naming target plus safety pair —
/// drive recovery, which the critical message states plainly.
async fn funnel_to_safety<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    safety: &PairedBackupManifest,
    reason: String,
) {
    // The journal target is the bound binary, not the override:
    // until the safety restore lands, the server that could be
    // running (and that crash recovery must find) is the one
    // the failed restore spawned from the bound snapshot. The
    // override field still covers the post-restore spawn.
    let safety_journal = rolling_back_journal(
        safety,
        &ctx.backups_dir,
        &ctx.paths,
        ctx.bound.memos.port.unwrap_or_default(),
        ctx.version.clone(),
        ctx.bound.paths.memos_bin.clone(),
    );
    let rewrite_error = match write_journal(&ctx.paths, &safety_journal).await {
        Ok(()) => None,
        Err(error) => {
            session.log(format!(
                "could not rewrite the restore journal to name the safety backup: {error}"
            ));
            Some(error)
        }
    };
    let context = RollbackContext {
        journal: safety_journal,
        backup_dir: paired_backup_dir(&ctx.backups_dir, &safety.backup_id),
        install_start_config: ctx.op_config.clone(),
    };
    match Box::pin(rollback_to_pair(app, state, session, ports, &context)).await {
        Ok(manifest) => session.rolled_back(
            format!(
                "{reason}; the safety backup ({}) was restored and is serving, \
                 binary included. Data written after that backup was taken has been lost.",
                safety.backup_id
            ),
            manifest.from_version,
            Some(safety.backup_id.clone()),
            Some(safety.backup_id.clone()),
        ),
        Err(detail) => {
            let detail = match &rewrite_error {
                Some(error) => format!(
                    "{detail}; the install journal could not be rewritten to name \
                     the safety backup ({error}); recovery is required with the \
                     journal still naming the target and safety pair"
                ),
                None => detail,
            };
            critical_session(state, session, detail, true)
        }
    }
}

fn record_spawn_failure(state: &AppState, ctx: &OpContext, backup_id: &str, detail: &str) {
    state
        .server_status
        .record_spawn_failure(ServerSpawnFailure {
            path: ctx.bound.paths.memos_bin.to_string_lossy().into_owned(),
            error: format!(
                "backup {backup_id} was created but the Memos server did not restart: {detail}"
            ),
        });
}

async fn remove_staging(staging_dir: &Path) {
    let _ = tokio::fs::remove_dir_all(staging_dir).await;
}

/// State after the shared restore preamble: stopped with
/// proof, safety backup captured, journal durably written.
struct PreparedRestore {
    proof: StoppedProof,
    safety: PairedBackupManifest,
    journal: Journal,
}

/// Shared restore preamble: stop with proof, cancel-after-stop
/// safety capture, mandatory safety backup, required journal
/// write (built by `make_journal` from the safety manifest),
/// and the cancel-after-journal funnel. `None` means a
/// terminal state was already recorded.
async fn prepare_restore<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    make_journal: impl FnOnce(&PairedBackupManifest) -> Journal,
) -> Option<PreparedRestore> {
    let stop = stop_with_proof(
        state,
        session,
        &ctx.bound.paths.memos_db_file,
        LegPhase::Stopping,
    )
    .await;
    let (proof, was_running) =
        Box::pin(stop_or_report(app, state, session, ports, ctx, stop)).await?;

    if cancel_requested(state, session) {
        let outcome = Box::pin(abort_after_stop(
            app,
            state,
            session,
            ports,
            ctx,
            was_running,
        ))
        .await;
        apply_abort(state, session, outcome);
        return None;
    }

    let safety = match create_backup(
        session,
        &ctx.bound,
        &ctx.backups_dir,
        ctx.version.clone(),
        ctx.version.clone(),
    )
    .await
    {
        Ok(safety) => safety,
        Err(error) => {
            match restart_old(app, state, session, ports, ctx, was_running).await {
                Ok(_) => fail_session(
                    session,
                    format!(
                        "safety backup failed ({error}); the previous server state was restored"
                    ),
                ),
                Err(restart_error) => critical_session(
                    state,
                    session,
                    format!(
                        "safety backup failed ({error}); restarting the previous server failed: {restart_error}"
                    ),
                    false,
                ),
            }
            return None;
        }
    };
    session.log(format!("safety backup {}", safety.backup_id));

    let journal = make_journal(&safety);
    if let Err(error) = write_journal(&ctx.paths, &journal).await {
        match restart_old(app, state, session, ports, ctx, was_running).await {
            Ok(_) => fail_session(
                session,
                format!(
                    "could not write the restore journal ({error}); safety backup {} \
                     was retained and the previous server state was restored",
                    safety.backup_id
                ),
            ),
            Err(restart_error) => critical_session(
                state,
                session,
                format!(
                    "could not write the restore journal ({error}); \
                     restarting the previous server failed: {restart_error}"
                ),
                false,
            ),
        }
        return None;
    }

    if cancel_requested(state, session) {
        // No pair mutation has happened yet (stop + safety
        // capture + journal write only), so this is still the
        // pre-commit cancel: delete the journal and restart
        // the old snapshot when a server was running, exactly
        // like the install funnel's post-journal cancel. Only a
        // failed journal delete falls through to the safety
        // funnel, which rewrites the journal under it.
        match crate::server_updater::journal::delete_journal(&ctx.paths).await {
            Ok(()) => match restart_old(app, state, session, ports, ctx, was_running).await {
                Ok(_) => session.cancelled(),
                Err(error) => critical_session(state, session, error, false),
            },
            Err(_) => {
                funnel_to_safety(
                    app,
                    state,
                    session,
                    ports,
                    ctx,
                    &safety,
                    "restore cancelled after the safety backup".to_string(),
                )
                .await;
            }
        }
        return None;
    }

    Some(PreparedRestore {
        proof,
        safety,
        journal,
    })
}

/// Shared restore tail: wholesale rebind from the operation
/// snapshot, restored-database check, journal port rewrite,
/// start + budgeted gate, cancel conversion, and baseline
/// absorb. Any failure returns its reason for the caller to
/// funnel to the safety pair.
// Why: every parameter is operation state the tail genuinely
// needs; bundling them into a struct would widen the seam
// without hiding complexity.
#[allow(clippy::too_many_arguments)]
async fn rebind_start_and_absorb<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    journal: &mut Journal,
    expected_tag: Option<&str>,
    purge_required: bool,
) -> Result<String, String> {
    let runtime = probe_and_rebind(app, state, ports, &ctx.op_config).await?;
    if !crate::startup::same_path(&runtime.paths.memos_db_file, &ctx.op_db) {
        return Err(format!(
            "restore rebind resolved {} instead of the restored database {}",
            runtime.paths.memos_db_file.display(),
            ctx.op_db.display()
        ));
    }
    journal.port = runtime.memos.port.unwrap_or_default();
    if let Err(error) = write_journal(&ctx.paths, journal).await {
        session.log(format!("journal port update failed (continuing): {error}"));
    }
    let reported = start_and_gate(
        app,
        state,
        session,
        ports,
        &runtime,
        &ctx.baseline,
        expected_tag,
        purge_required,
        (LegPhase::Starting, LegPhase::HealthChecking),
    )
    .await
    .map_err(|detail| format!("{detail}; the restored server did not become ready"))?;
    if cancel_requested(state, session) {
        return Err("restore cancelled during start".to_string());
    }
    absorb_probed_baseline(state, ports.is_debug, &ctx.op_config, &runtime).await;
    Ok(reported)
}
