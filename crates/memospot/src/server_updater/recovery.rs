//! Journal crash recovery and manual rollback.
//!
//! The recovery proof sequence is the security core: a restore
//! may only run on a stopped proof — a record recovery clear
//! other than `NoRecord`, a scan-found target process
//! terminated by verified identity, or an empty scan plus no
//! responder on the journal's bound port. `NoRecord` alone never
//! proves anything (spawn precedes PID-save), and a corrupt
//! journal mints no proof from a guessed port.

#[cfg(test)]
mod tests;

pub(crate) use crate::whole_server::stop::journal_stopped_proof;

use super::commit::{OperationPorts, check_blockers};
use super::journal::{
    Journal, JournalPhase, JournalRead, delete_journal, read_journal, rolling_back_journal,
    updater_paths, write_journal,
};
use super::session::{OperationKind, OperationPhase, ServerUpdaterSession};
use crate::paired_backup::{
    RestoreDestination, list_paired_backups, paired_backup_dir, read_paired_manifest,
    restore_paired_backup, verify_paired_backup,
};
use crate::runtime_config::AppState;
use crate::startup::same_path;
use crate::whole_server::{
    RollbackContext, absorb_probed_baseline, backups_dir_for, persist_probed_port,
    resolve_bound_runtime, rewrite_active_from_manifest, rollback_to_pair, start_and_gate,
};
use config::Config;
use std::path::{Path, PathBuf};

fn fail(session: &ServerUpdaterSession, error: impl Into<String>) {
    super::commit::fail_session(session, error);
}

fn critical_recovery(
    state: &AppState,
    session: &ServerUpdaterSession,
    error: impl Into<String>,
) {
    super::commit::critical_session(state, session, error, true);
}

/// Drift gates shared by recovery and manual rollback. Both
/// comparisons resolve the CURRENT configuration snapshot (the
/// one being restored against), not the bound runtime: config
/// saves persist during recovery-required without rebinding, so
/// the bound snapshot can name paths the saved config has
/// already repaired — or newly broken. Errors name both paths.
fn check_drift(
    state: &AppState,
    ports_is_debug: bool,
    app_version: &str,
    config_snapshot: &Config,
    paths: &super::journal::UpdaterPaths,
    recorded_db: &Path,
) -> Result<(), String> {
    let binary_path_set = !config_snapshot
        .memos
        .binary_path
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty();
    let (resolved_db, resolved_bin) = match crate::whole_server::resolve_config_paths_typed(
        state,
        config_snapshot,
        ports_is_debug,
        app_version,
    ) {
        Ok((resolved_db, resolved_bin, _)) => (resolved_db, Some(resolved_bin)),
        Err(error @ crate::startup::ResolveRuntimeError::MemosBinaryNotFound)
            if !binary_path_set =>
        {
            // Only the missing-binary failure takes the fallback:
            // after a crashed adopt the override is gone and the
            // bundled candidate may be too, yet restoring the
            // backup recreates the override and resolution
            // succeeds again. Every other resolution failure
            // (unwritable database, invalid data directory, …)
            // keeps refusing as a resolution error below, never
            // as a phantom path drift.
            let effective =
                crate::server_restart::effective_snapshot(config_snapshot, ports_is_debug);
            match crate::startup::resolved_database_file(
                &effective.memos,
                &state.runtime_snapshot().paths.memospot_data,
            ) {
                Ok(db) if same_path(&db, recorded_db) => {
                    return Ok(());
                }
                Ok(db) => {
                    return Err(format!(
                        "database path drift: current {} differs from the recorded {}",
                        db.display(),
                        recorded_db.display()
                    ));
                }
                Err(fallback_error) => {
                    return Err(format!(
                        "current configuration cannot be resolved: {error}; \
                         database resolution also failed: {fallback_error}"
                    ));
                }
            }
        }
        Err(error) => {
            return Err(format!("current configuration cannot be resolved: {error}"));
        }
    };
    if !same_path(&resolved_db, recorded_db) {
        return Err(format!(
            "database path drift: current {} differs from the recorded {}",
            resolved_db.display(),
            recorded_db.display()
        ));
    }
    if binary_path_set
        && let Some(resolved_bin) = &resolved_bin
        && !same_path(resolved_bin, &paths.active_binary)
    {
        return Err(format!(
            "configured binary path {} shadows the restored override {}",
            resolved_bin.display(),
            paths.active_binary.display()
        ));
    }
    Ok(())
}

/// Rebind + start + gate after a restore, for the recovery
/// retry. A now-remote target completes the restore without a
/// start. Returns the reported version when a server started.
///
/// On failure the restored state is left recoverable: a fresh
/// spawn failure naming the real error replaces any stale
/// startup record (whose journal is already gone), and
/// recovery-required is raised again so the banner retry —
/// which restores the latest pair idempotently — stays
/// available instead of stranding the loader on a stale message.
async fn finish_restore_start<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    config_snapshot: &Config,
    expected_tag: Option<&str>,
) -> Result<Option<String>, String> {
    let paths = super::journal::updater_paths(&state.runtime_snapshot().paths.memospot_data);
    match finish_restore_start_inner(app, state, session, ports, config_snapshot, expected_tag)
        .await
    {
        Ok(reported) => Ok(reported),
        Err(detail) => {
            state.server_status.record_spawn_failure(
                crate::runtime_config::ServerSpawnFailure {
                    path: paths.active_binary.to_string_lossy().into_owned(),
                    error: format!("restored Memos server did not start: {detail}"),
                },
            );
            state.set_server_recovery_required(true);
            Err(detail)
        }
    }
}

async fn finish_restore_start_inner<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    config_snapshot: &Config,
    expected_tag: Option<&str>,
) -> Result<Option<String>, String> {
    let runtime = resolve_bound_runtime(app, state, &ports.whole, config_snapshot).await?;
    if !runtime.active_server.target.is_managed() {
        session.log(
            "a remote Memos server is configured; restored files left in place, \
             no local server started"
                .to_string(),
        );
        // The restore completed against a now-remote target:
        // rebind to it, clear the startup spawn failure the
        // loader is still showing, and reconnect main windows
        // onto the remote origin instead of stranding them.
        state.rebind_runtime(runtime.clone());
        state.server_status.clear_spawn_failure();
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return Ok(expected_tag.map(str::to_string));
    }
    if let Some(probed_port) = runtime.memos.port {
        persist_probed_port(state, ports.whole.is_debug, config_snapshot, probed_port).await;
    }
    state.rebind_runtime(runtime.clone());
    let baseline = (*state.config.restart_baseline_snapshot()).clone();
    let reported = match start_and_gate(
        app,
        state,
        session,
        &ports.whole,
        &runtime,
        &baseline,
        expected_tag,
        false,
        (
            crate::whole_server::LegPhase::Starting,
            crate::whole_server::LegPhase::HealthChecking,
        ),
    )
    .await
    {
        Ok(reported) => reported,
        Err(detail) => {
            // Never leave a spawned-but-unready restored server
            // running unattended (mirrors the rollback funnel).
            let _ = state.managed_memos_server.stop_for_restart().await;
            return Err(detail);
        }
    };
    absorb_probed_baseline(state, ports.whole.is_debug, config_snapshot, &runtime).await;
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    Ok(Some(reported))
}

/// Banner retry: complete the restore a crashed install or
/// rollback left behind. The only operation permitted while
/// recovery-required is set.
pub(crate) async fn run_recover<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
) {
    if let Err(error) = session.begin(OperationKind::Recover) {
        session.fail(error);
        return;
    }
    session.set_phase(OperationPhase::Recovering);
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let retry_config: Config = (*state.config.snapshot().current).clone();

    match read_journal(&paths).await {
        JournalRead::Present(journal) => {
            Box::pin(recover_present_journal(
                app,
                state,
                session,
                ports,
                &paths,
                &retry_config,
                &journal,
            ))
            .await
        }
        other => {
            if !state.is_server_recovery_required() {
                fail(session, "no install journal needs recovery");
                return;
            }
            if let JournalRead::Corrupt { error, .. } = &other {
                session.log(format!(
                    "install journal unreadable ({error}); \
                     recovering from the latest paired backup"
                ));
            }
            let data_dir = state.runtime_snapshot().paths.memospot_data.clone();
            recover_latest_backup(app, state, session, ports, &paths, &data_dir, &retry_config)
                .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn recover_present_journal<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    paths: &super::journal::UpdaterPaths,
    retry_config: &Config,
    journal: &Journal,
) {
    let mut proof_binaries = vec![journal.override_binary.clone()];
    // The journal target joins the scan only when the operation
    // could actually have spawned it: the durable phase is past
    // `backed_up` (the marker precedes every spawn) and the
    // override is no longer executable (an adopt removal already
    // happened; for installs the target is the override itself
    // and dedupes above). Scanning the target in the
    // pre-removal window could terminate an unrelated system
    // Memos process at the bundled-search path.
    if journal.target_binary_path != journal.override_binary
        && journal.phase != JournalPhase::BackedUp
        && !crate::user_path::is_executable_file(&journal.override_binary)
    {
        proof_binaries.push(journal.target_binary_path.clone());
    }
    let proof = match journal_stopped_proof(
        state,
        &proof_binaries,
        Some(journal.port),
        &retry_config.memos,
    )
    .await
    {
        Ok(proof) => proof,
        Err(detail) => return fail(session, detail),
    };
    // Select the pair to restore before binding anything: the
    // journal's target, or — when the target is missing,
    // corrupt, or fails hash verification — the safety backup
    // the journal names. Verification runs before the journal
    // rewrite below, mirroring the latest-backup retry: binding
    // a journal to an unverifiable pair would wedge every retry
    // on the same broken artifacts.
    let backup_dir = paired_backup_dir(&journal.backups_dir, &journal.backup_id);
    let (manifest, backup_id, backup_dir) = match verify_paired_backup(&backup_dir).await {
        Ok(manifest) => (manifest, journal.backup_id.clone(), backup_dir),
        Err(target_error) => match &journal.safety_backup_id {
            None => {
                return fail(
                    session,
                    format!(
                        "referenced backup {} is unavailable: {target_error}",
                        journal.backup_id
                    ),
                );
            }
            Some(safety_id) => {
                let safety_dir = paired_backup_dir(&journal.backups_dir, safety_id);
                match verify_paired_backup(&safety_dir).await {
                    Ok(manifest) => (manifest, safety_id.clone(), safety_dir),
                    Err(safety_error) => {
                        return fail(
                            session,
                            format!(
                                "backup {} is unavailable: {target_error}; \
                                 safety backup {safety_id} is also unavailable: {safety_error}",
                                journal.backup_id
                            ),
                        );
                    }
                }
            }
        },
    };

    if let Err(detail) = check_drift(
        state,
        ports.whole.is_debug,
        &app.package_info().version.to_string(),
        retry_config,
        paths,
        &manifest.source_db_path,
    ) {
        return fail(session, detail);
    }

    // Durable `rolling_back` marker naming the selected pair
    // before the restore mutation. When the safety pair was
    // selected the journal stops naming a fallback for itself.
    let mut rolling = rolling_back_journal(
        &manifest,
        &journal.backups_dir,
        paths,
        journal.port,
        journal.from_version.clone(),
        paths.active_binary.clone(),
    );
    rolling.backup_id = backup_id.clone();
    rolling.safety_backup_id = if backup_id == journal.backup_id {
        journal.safety_backup_id.clone()
    } else {
        None
    };
    if let Err(error) = write_journal(paths, &rolling).await {
        return critical_recovery(
            state,
            session,
            format!("could not write the rollback journal: {error}"),
        );
    }

    if let Err(error) = restore_paired_backup(
        &backup_dir,
        &RestoreDestination {
            database_path: manifest.source_db_path.clone(),
            override_binary_path: paths.active_binary.clone(),
            override_dist_path: paths.active_dist.clone(),
        },
        proof,
    )
    .await
    {
        return critical_recovery(state, session, format!("restore failed: {error}"));
    }
    complete_restore(
        app,
        state,
        session,
        ports,
        paths,
        retry_config,
        &manifest,
        backup_id,
    )
    .await;
}

/// Shared recovery tail after a successful restore: rewrite the
/// active record, delete the journal, clear recovery-required,
/// then start the restored server. Delete failure keeps the
/// journal and flag (critical) so a later retry cannot silently
/// discard writes made after a reported success.
#[allow(clippy::too_many_arguments)]
async fn complete_restore<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    paths: &super::journal::UpdaterPaths,
    retry_config: &Config,
    manifest: &crate::paired_backup::PairedBackupManifest,
    backup_id: String,
) {
    if let Err(error) = rewrite_active_from_manifest(paths, manifest).await {
        return critical_recovery(
            state,
            session,
            format!("could not rewrite the active record: {error}"),
        );
    }
    if let Err(error) = delete_journal(paths).await {
        return critical_recovery(
            state,
            session,
            format!("could not delete the install journal: {error}"),
        );
    }
    state.set_server_recovery_required(false);

    match finish_restore_start(
        app,
        state,
        session,
        ports,
        retry_config,
        manifest.from_version.as_deref(),
    )
    .await
    {
        Ok(reported) => session.succeed(reported, Some(backup_id)),
        Err(detail) => fail(
            session,
            format!("the backup was restored but the server did not start: {detail}"),
        ),
    }
}

/// Recovery with no readable journal (corrupt, or deleted by an
/// earlier retry whose start then failed): prove ownership (the
/// bound runtime port stands in for the lost journal port in
/// the absent-scan responder check — a corrupt journal can only
/// arise from a torn write the atomic rename normally
/// prevents), verify the newest restorable backup's artifacts
/// (skipping pairs that no longer verify), drift-check its
/// manifest, write a fresh durable `rolling_back` journal
/// binding this pair, and only then restore — so a crash
/// mid-restore always classifies recovery-required at the next
/// startup. Verification runs before the journal write: binding
/// a journal to an unverifiable pair would route every retry
/// through the journal-bound path and wedge on the same broken
/// artifacts, and when no pair verifies the refusal binds
/// nothing (a retry after repair can still proceed).
async fn recover_latest_backup<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    paths: &super::journal::UpdaterPaths,
    data_dir: &Path,
    retry_config: &Config,
) {
    let bound = state.runtime_snapshot();
    let fallback_port = bound.memos.port;
    // Classification reads the BOUND snapshot, never the saved
    // config: config saves do not rebind, so a custom binary
    // path cleared in Settings must not reclassify the binary
    // this run actually bound.
    let bound_bin = bound.paths.memos_bin.clone();
    let mut proof_binaries = vec![paths.active_binary.clone()];
    // The bundled candidate joins the scan only in the
    // fallback-bound case: startup resolution failed and bound
    // the snapshot to the active path adopt removed (managed
    // bound target, no explicit binary path in the bound
    // snapshot, override not executable). Adding it still
    // requires current resolution to land on the bundled tier
    // below; scanning a search result in any other state could
    // terminate an unrelated system Memos process this
    // operation never spawned.
    let fallback_bound = bound_bin == paths.active_binary
        && !crate::user_path::is_executable_file(&paths.active_binary)
        && bound
            .memos
            .binary_path
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
        && bound.active_server.target.is_managed();
    // The bound binary joins the scan only when it is the
    // bundled tier on a managed bound target: an explicitly
    // configured binary is never scanned here, because no
    // updater operation could have spawned it and the drift
    // gate below refuses it anyway — terminating it first would
    // kill a process this recovery then declines to restore over.
    let bound_origin = crate::startup::binary_origin(
        &bound_bin,
        bound.memos.binary_path.as_deref(),
        &bound.paths.memospot_data,
    );
    if bound_bin != paths.active_binary
        && bound_origin == crate::paired_backup::BinaryOrigin::Bundled
        && bound.active_server.target.is_managed()
    {
        proof_binaries.push(bound_bin.clone());
    }
    // In the fallback case the candidate to scan is the binary
    // the saved configuration resolves to NOW: startup failed
    // for some reason at launch (the snapshot fell back to the
    // active path), and whatever the bundled tier resolves to
    // at recovery time is what the crashed adopt spawned. When
    // resolution still fails, no candidate is added: the drift
    // gate below refuses from the typed error without scanning
    // search results it cannot tie to this operation.
    if fallback_bound
        && let Ok((_, resolved_bin, _)) = crate::whole_server::resolve_config_paths_typed(
            state,
            retry_config,
            ports.whole.is_debug,
            &app.package_info().version.to_string(),
        )
        && crate::startup::binary_origin(
            &resolved_bin,
            retry_config.memos.binary_path.as_deref(),
            &bound.paths.memospot_data,
        ) == crate::paired_backup::BinaryOrigin::Bundled
        && !proof_binaries.contains(&resolved_bin)
    {
        proof_binaries.push(resolved_bin);
    }
    let proof =
        match journal_stopped_proof(state, &proof_binaries, fallback_port, &retry_config.memos)
            .await
        {
            Ok(proof) => proof,
            Err(detail) => return fail(session, detail),
        };

    let backups_dir = backups_dir_for(state, data_dir);
    let listings = match list_paired_backups(&backups_dir) {
        Ok(listings) => listings,
        Err(error) => return fail(session, format!("could not list backups: {error}")),
    };
    let mut selected: Option<(
        crate::paired_backup::BackupListing,
        crate::paired_backup::PairedBackupManifest,
    )> = None;
    for listing in &listings {
        if !listing.restorable {
            session.log(format!(
                "skipping unrestorable backup {}",
                listing.backup_id
            ));
            continue;
        }
        match verify_paired_backup(&listing.dir).await {
            Ok(manifest) => {
                selected = Some((listing.clone(), manifest));
                break;
            }
            Err(error) => session.log(format!(
                "skipping backup {}: artifacts failed verification: {error}",
                listing.backup_id
            )),
        }
    }
    let Some((latest, manifest)) = selected else {
        return fail(
            session,
            "no restorable paired backup with verified artifacts exists",
        );
    };
    if let Err(detail) = check_drift(
        state,
        ports.whole.is_debug,
        &app.package_info().version.to_string(),
        retry_config,
        paths,
        &manifest.source_db_path,
    ) {
        return fail(session, detail);
    }

    // Durable marker before the restore mutation: a crash during
    // the restore commit must classify recovery-required at the
    // next startup (never spawn a torn pair), and the journal
    // binds this retry to the exact pair being restored. The
    // atomic write also supersedes any corrupt journal bytes.
    let (current_version, _) = crate::whole_server::current_version(state, paths).await;
    let mut journal = rolling_back_journal(
        &manifest,
        &backups_dir,
        paths,
        fallback_port.unwrap_or_default(),
        current_version,
        paths.active_binary.clone(),
    );
    journal.backup_id = latest
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| latest.backup_id.clone());
    if let Err(error) = write_journal(paths, &journal).await {
        return critical_recovery(
            state,
            session,
            format!("could not write the rollback journal: {error}"),
        );
    }

    if let Err(error) = restore_paired_backup(
        &latest.dir,
        &RestoreDestination {
            database_path: manifest.source_db_path.clone(),
            override_binary_path: paths.active_binary.clone(),
            override_dist_path: paths.active_dist.clone(),
        },
        proof,
    )
    .await
    {
        return critical_recovery(state, session, format!("restore failed: {error}"));
    }

    complete_restore(
        app,
        state,
        session,
        ports,
        paths,
        retry_config,
        &manifest,
        latest.backup_id.clone(),
    )
    .await;
}

/// Manual rollback to the confirmed latest paired backup. The
/// UI confirms data loss first; `backup_id` binds that
/// confirmation to the pair that will be restored.
pub(crate) async fn run_manual_rollback<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    backup_id: &str,
) {
    if let Err(error) = session.begin(OperationKind::Rollback) {
        session.fail(error);
        return;
    }
    if let Err(blocker) = check_blockers(state) {
        // Manual rollback has its own wording for the same gates;
        // the recovery-required refusal is shared.
        return fail(session, blocker.to_string());
    }
    let bound = state.runtime_snapshot();
    let paths = updater_paths(&bound.paths.memospot_data);
    let op_config: Config = (*state.config.snapshot().current).clone();
    let backups_dir = backups_dir_for(state, &bound.paths.memospot_data);

    let listings = match list_paired_backups(&backups_dir) {
        Ok(listings) => listings,
        Err(error) => return fail(session, format!("could not list backups: {error}")),
    };
    let Some(latest) = listings.first() else {
        return fail(session, "no paired backup exists to roll back to");
    };
    if !latest.restorable || latest.backup_id != backup_id {
        return fail(
            session,
            "the latest backup changed; review the rollback confirmation again",
        );
    }
    let backup_dir: PathBuf = latest.dir.clone();
    let manifest = match read_paired_manifest(&backup_dir).await {
        Ok(manifest) => manifest,
        Err(error) => {
            return fail(
                session,
                format!("backup {} is unreadable: {error}", latest.backup_id),
            );
        }
    };
    if let Err(detail) = check_drift(
        state,
        ports.whole.is_debug,
        &app.package_info().version.to_string(),
        &op_config,
        &paths,
        &manifest.source_db_path,
    ) {
        return fail(session, detail);
    }
    // Verify artifacts before writing the journal or stopping
    // anything: an unusable pair must refuse untouched, not
    // strand the server in recovery-required over a backup
    // that was already known broken.
    if let Err(error) = crate::paired_backup::verify_paired_backup(&backup_dir).await {
        return fail(
            session,
            format!("backup {} failed verification: {error}", latest.backup_id),
        );
    }

    let (current_version, _) = crate::whole_server::current_version(state, &paths).await;
    let mut journal = rolling_back_journal(
        &manifest,
        &backups_dir,
        &paths,
        bound.memos.port.unwrap_or_default(),
        current_version,
        paths.active_binary.clone(),
    );
    journal.backup_id = backup_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| manifest.backup_id.clone());
    // Required durable marker before the first mutation (the
    // stop inside the funnel is not a pair mutation, and a
    // failed write leaves the running server untouched).
    if let Err(error) = write_journal(&paths, &journal).await {
        return fail(
            session,
            format!("could not write the rollback journal: {error}"),
        );
    }

    let context = RollbackContext {
        backup_dir,
        journal,
        install_start_config: op_config,
    };
    match Box::pin(rollback_to_pair(
        app,
        state,
        session,
        &ports.whole,
        &context,
    ))
    .await
    {
        Ok(restored) => {
            session.rolled_back(
                "rolled back to the pre-update backup; data written after that \
                 backup was taken has been lost"
                    .to_string(),
                restored.from_version,
            );
        }
        Err(detail) => critical_recovery(state, session, detail),
    }
}
