//! Install orchestrator: re-validate, stage, then commit
//! (stop → backup → journal → swap → rebind → start → gate)
//! with the rollback funnel on any commit failure. The running
//! server is never stopped before the staged asset is verified.

#[cfg(test)]
mod tests;

use super::commit::{
    OperationPorts, check_blockers, critical_session, fail_session, rollback_funnel,
    swap_staged,
};
use super::download::{PrepareError, prepare_staged};
use super::journal::{
    ActiveOrigin, ActiveRecord, Journal, JournalPhase, delete_journal, updater_paths,
    write_active_record, write_journal,
};
use super::release::{ReleaseSource, find_checksum_asset, resolve_assets};
use super::session::{OperationKind, ServerUpdaterSession};
use crate::runtime_config::AppState;
use crate::whole_server::{
    LegPhase, StopLegError, absorb_probed_baseline, backups_dir_for, cancel_requested,
    create_backup, current_version, probe_and_rebind, restart_old_snapshot, start_and_gate,
    stop_with_proof,
};
use config::Config;

/// One install request from the updater screen. The asset name
/// is re-validated server-side against a fresh release fetch;
/// the frontend's choice is never trusted.
pub(crate) struct InstallRequest {
    pub source: ReleaseSource,
    pub tag: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub glob_override: Option<String>,
}

/// Run one install under the caller's already-claimed operation
/// lock guard. Terminal state is always recorded on the session.
pub(crate) async fn run_install<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    request: InstallRequest,
) {
    if let Err(error) = session.begin(OperationKind::Install) {
        session.fail(error);
        return;
    }
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let install_start_config: Config = (*state.config.snapshot().current).clone();
    let install_start_runtime = state.runtime_snapshot();
    let baseline_config: Config = (*state.config.restart_baseline_snapshot()).clone();

    if let Err(blocker) = check_blockers(state) {
        fail_session(session, blocker.to_string());
        return;
    }

    // Trust boundary: re-fetch the release and re-resolve; only a
    // backend-resolved match may proceed.
    let release = match ports
        .github
        .fetch_release(&request.source, &request.tag)
        .await
    {
        Ok(release) => release,
        Err(error) => return fail_session(session, error.to_string()),
    };
    let (platform, arch) = match super::release::host_platform_arch() {
        Ok(pair) => pair,
        Err(error) => return fail_session(session, error.to_string()),
    };
    let resolution = resolve_assets(
        &request.source,
        platform,
        arch,
        &release.assets,
        request.glob_override.as_deref(),
    );
    let Some(asset) = resolution
        .matches
        .iter()
        .find(|asset| asset.name == request.asset_name)
        .cloned()
    else {
        return fail_session(
            session,
            format!(
                "selected asset {} is no longer available in release {}",
                request.asset_name, request.tag
            ),
        );
    };
    if asset.size != request.asset_size {
        return fail_session(
            session,
            format!(
                "selected asset {} changed size ({} bytes when picked, {} now); \
                 resolve the release again before installing",
                request.asset_name, request.asset_size, asset.size
            ),
        );
    }
    let checksum_asset = find_checksum_asset(&release.assets);

    // Boxed at the funnel seams: the nested poll chain otherwise
    // overflows the async worker stack on long commit paths.
    let staged = match Box::pin(prepare_staged(
        state,
        session,
        &*ports.github,
        &paths,
        &asset,
        checksum_asset.as_ref(),
    ))
    .await
    {
        Ok(staged) => staged,
        Err(PrepareError::Cancelled) => {
            session.cancelled();
            return;
        }
        Err(error) => return fail_session(session, error.to_string()),
    };

    // From here the funnel owns every exit: staging is consumed
    // by the swap or deleted on rollback. Terminal session state
    // is recorded by the funnel itself.
    let _ = Box::pin(commit_install(
        app,
        state,
        session,
        ports,
        &request,
        &staged,
        &install_start_config,
        &install_start_runtime,
        &baseline_config,
    ))
    .await;
    let _ = tokio::fs::remove_dir_all(&staged.staging_dir).await;
}

#[allow(clippy::too_many_arguments)]
async fn commit_install<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    request: &InstallRequest,
    staged: &super::download::StagedInstall,
    install_start_config: &Config,
    install_start_runtime: &crate::runtime_config::RuntimeContext,
    baseline_config: &Config,
) -> Result<(), ()> {
    let paths = updater_paths(&install_start_runtime.paths.memospot_data);
    let backups_dir = backups_dir_for(state, &install_start_runtime.paths.memospot_data);
    let (from_version, _) = current_version(state, &paths).await;

    // Funnel rollback for any post-backup commit failure. The
    // journal is threaded through so the funnel, not the caller,
    // owns its phases.
    let mut journal: Option<Journal>;

    // Pre-stop blocker recheck; the staged server is untouched.
    if let Err(blocker) = check_blockers(state) {
        fail_session(session, blocker.to_string());
        return Err(());
    }

    // The snapshot the commit legs rebind from must name the
    // same database the backup will capture. Both resolve from
    // the install-start clone, so this catches a saved-but-
    // unapplied divergence present at install start (e.g. a
    // failed hot apply) before the healthy server stops. A
    // save landing during staging is invisible here and to the
    // legs alike; check_blockers re-reads the live config only
    // for its binary-path/remote/recovery gates.
    match crate::whole_server::resolve_config_paths(
        state,
        install_start_config,
        ports.whole.is_debug,
        &app.package_info().version.to_string(),
    ) {
        Ok((resolved_db, _, is_managed)) if is_managed => {
            if !crate::startup::same_path(
                &resolved_db,
                &install_start_runtime.paths.memos_db_file,
            ) {
                fail_session(
                    session,
                    format!(
                        "saved Memos settings resolve to a different database ({} instead of {}); \
                         restart Memospot or fix Settings before updating",
                        resolved_db.display(),
                        install_start_runtime.paths.memos_db_file.display()
                    ),
                );
                return Err(());
            }
        }
        Ok(_) => {
            fail_session(
                session,
                "saved Memos settings resolve to a non-managed target; \
                 fix Settings before updating",
            );
            return Err(());
        }
        Err(detail) => {
            fail_session(
                session,
                format!(
                    "saved Memos settings cannot be resolved ({detail}); \
                     fix Settings before updating"
                ),
            );
            return Err(());
        }
    }
    if cancel_requested(state, session) {
        session.cancelled();
        return Err(());
    }

    // Stop with proof. A still-unverifiable checkpoint aborts
    // pre-backup and restarts the old snapshot.
    let was_running = match stop_with_proof(
        state,
        session,
        &install_start_runtime.paths.memos_db_file,
        LegPhase::Stopping,
    )
    .await
    {
        Ok((_, was_running)) => was_running,
        Err(error) => {
            match error {
                StopLegError::CheckpointFailed(detail) => {
                    match restart_old_snapshot(
                        app,
                        state,
                        session,
                        &ports.whole,
                        baseline_config,
                        from_version.as_deref(),
                        true,
                    )
                    .await
                    {
                        Ok(_) => fail_session(
                            session,
                            format!("{detail}; the previous server state was restored"),
                        ),
                        Err(restart_error) => critical_session(
                            state,
                            session,
                            format!(
                                "{detail}; restarting the previous server failed: {restart_error}"
                            ),
                            false,
                        ),
                    }
                }
                StopLegError::Critical(detail) => {
                    critical_session(state, session, detail, false)
                }
            }
            return Err(());
        }
    };

    if cancel_requested(state, session) {
        match restart_old_snapshot(
            app,
            state,
            session,
            &ports.whole,
            baseline_config,
            from_version.as_deref(),
            was_running,
        )
        .await
        {
            Ok(_) => session.cancelled(),
            Err(error) => critical_session(state, session, error, false),
        }
        return Err(());
    }

    // Mandatory paired backup. Failure restarts the old server;
    // nothing is swapped and no journal exists yet.
    let manifest = match create_backup(
        session,
        install_start_runtime,
        &backups_dir,
        from_version.clone(),
        Some(request.tag.clone()),
    )
    .await
    {
        Ok(manifest) => manifest,
        Err(error) => {
            match restart_old_snapshot(
                app,
                state,
                session,
                &ports.whole,
                baseline_config,
                from_version.as_deref(),
                was_running,
            )
            .await
            {
                Ok(_) => fail_session(
                    session,
                    format!(
                        "paired backup failed ({error}); the previous server state was restored"
                    ),
                ),
                Err(restart_error) => critical_session(
                    state,
                    session,
                    format!(
                        "paired backup failed ({error}); restarting the previous server failed: {restart_error}"
                    ),
                    false,
                ),
            }
            return Err(());
        }
    };
    session.log(format!("paired backup {}", manifest.backup_id));

    journal = Some(Journal {
        schema_version: super::journal::JOURNAL_SCHEMA_VERSION,
        phase: JournalPhase::BackedUp,
        backup_id: manifest.backup_id.clone(),
        safety_backup_id: None,
        backups_dir: backups_dir.clone(),
        database_file: install_start_runtime.paths.memos_db_file.clone(),
        override_binary: paths.active_binary.clone(),
        override_dist: paths.active_dist.clone(),
        target_tag: request.tag.clone(),
        target_binary_sha256: staged.binary_sha256.clone(),
        backup_binary_sha256: manifest.binary.sha256.clone(),
        port: install_start_runtime.memos.port.unwrap_or_default(),
        source_repo: request.source.slug(),
        asset_name: staged.asset_name.clone(),
        binary_source: manifest.binary_source.clone(),
        origin: ActiveOrigin::Install,
        from_version: manifest.from_version.clone(),
    });
    if let Err(error) = write_journal(&paths, journal.as_ref().expect("journal built")).await {
        match restart_old_snapshot(
            app,
            state,
            session,
            &ports.whole,
            baseline_config,
            from_version.as_deref(),
            was_running,
        )
        .await
        {
            Ok(_) => fail_session(
                session,
                format!(
                    "could not write the install journal ({error}); the paired backup \
                     {} was retained and the previous server state was restored",
                    manifest.backup_id
                ),
            ),
            Err(restart_error) => critical_session(
                state,
                session,
                format!(
                    "could not write the install journal ({error}); \
                     restarting the previous server failed: {restart_error}"
                ),
                false,
            ),
        }
        return Err(());
    }

    if cancel_requested(state, session) {
        match restart_old_snapshot(
            app,
            state,
            session,
            &ports.whole,
            baseline_config,
            from_version.as_deref(),
            was_running,
        )
        .await
        {
            Ok(_) => {
                // Best-effort: the on-disk journal is still
                // `backed_up` here, which startup auto-clears.
                let _ = delete_journal(&paths).await;
                session.cancelled();
            }
            // The on-disk journal is still `backed_up` (nothing
            // swapped), which startup auto-clears: not recovery-required.
            Err(error) => critical_session(state, session, error, false),
        }
        return Err(());
    }

    // Durable pre-swap marker: a required `swapped` write before
    // the first mutation, so `backed_up` on disk always means
    // nothing was swapped or restored yet.
    if let Some(current) = journal.as_mut() {
        current.phase = JournalPhase::Swapped;
    }
    if let Err(error) = write_journal(&paths, journal.as_ref().expect("journal built")).await {
        match restart_old_snapshot(
            app,
            state,
            session,
            &ports.whole,
            baseline_config,
            from_version.as_deref(),
            was_running,
        )
        .await
        {
            Ok(_) => {
                // Best-effort: the marker write failed, so the
                // on-disk journal is still `backed_up` and
                // startup auto-clears it.
                let _ = delete_journal(&paths).await;
                fail_session(
                    session,
                    format!("could not write the install journal ({error})"),
                );
            }
            // Marker write failed, so the on-disk journal is
            // still `backed_up` and auto-clearable: not recovery-required.
            Err(restart_error) => critical_session(
                state,
                session,
                format!(
                    "could not write the install journal ({error}); \
                     restarting the previous server failed: {restart_error}"
                ),
                false,
            ),
        }
        return Err(());
    }

    session.set_phase(super::session::OperationPhase::Swapping);
    if let Err(error) = swap_staged(&paths, staged).await {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            format!("swap failed: {error}"),
        )
        .await;
        return Err(());
    }
    let record = ActiveRecord {
        tag: request.tag.clone(),
        source_repo: request.source.slug(),
        asset_name: staged.asset_name.clone(),
        binary_sha256: staged.binary_sha256.clone(),
        installed_at: jiff::Timestamp::now().to_string(),
        origin: ActiveOrigin::Install,
    };
    if let Err(error) = write_active_record(&paths, &record).await {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            format!("could not write the active install record: {error}"),
        )
        .await;
        return Err(());
    }

    // Full blocker recheck at rebind: a remote switch or binary
    // path saved during the commit window must refuse here
    // (into rollback) instead of rebinding past it.
    if let Err(blocker) = check_blockers(state) {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            blocker.to_string(),
        )
        .await;
        return Err(());
    }

    let runtime = match probe_and_rebind(app, state, &ports.whole, install_start_config).await {
        Ok(runtime) => runtime,
        Err(error) => {
            rollback_funnel(
                app,
                state,
                session,
                ports,
                journal.clone(),
                install_start_config,
                error,
            )
            .await;
            return Err(());
        }
    };

    // The journal's bound port is truthful before spawn.
    if let Some(current) = journal.as_mut() {
        current.port = runtime.memos.port.unwrap_or_default();
        if let Err(error) = write_journal(&paths, current).await {
            session.log(format!("journal port update failed (continuing): {error}"));
        }
    }

    if cancel_requested(state, session) {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            "update cancelled during commit".to_string(),
        )
        .await;
        return Err(());
    }

    let reported = match start_and_gate(
        app,
        state,
        session,
        &ports.whole,
        &runtime,
        baseline_config,
        Some(&request.tag),
        true,
        (LegPhase::Starting, LegPhase::HealthChecking),
    )
    .await
    {
        Ok(reported) => reported,
        Err(error) => {
            rollback_funnel(
                app,
                state,
                session,
                ports,
                journal.clone(),
                install_start_config,
                error,
            )
            .await;
            return Err(());
        }
    };

    // A cancel that landed during start/health-check converts to
    // the rollback funnel now that the outcome is known; only a
    // cancel arriving after this point leaves the healthy
    // install standing.
    if cancel_requested(state, session) {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            "update cancelled during start".to_string(),
        )
        .await;
        return Err(());
    }

    // Success is only durable once the journal is gone.
    if let Err(error) = delete_journal(&paths).await {
        critical_session(
            state,
            session,
            format!(
                "the new Memos server is healthy but the install journal could not \
                 be deleted ({error}); recovery is required"
            ),
            true,
        );
        return Err(());
    }

    absorb_probed_baseline(state, ports.whole.is_debug, install_start_config, &runtime).await;
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    session.log(format!(
        "Memos server updated to {reported} (backup {})",
        manifest.backup_id
    ));
    session.succeed(Some(reported), Some(manifest.backup_id.clone()));
    Ok(())
}
