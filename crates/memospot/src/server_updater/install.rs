//! Install orchestrator: re-validate, stage, then commit
//! (stop → backup → journal → swap → rebind → start → gate)
//! with the rollback funnel on any commit failure. The running
//! server is never stopped before the staged asset is verified.
//!
//! The commit funnel itself is shared with bundled adopt
//! ([`super::adopt`]): one ordering owns every safety invariant
//! (database-drift gate, blocker rechecks, durable journal
//! phases, cancel boundaries, journal port rewrite, success
//! tail) and the caller supplies only the mutation — swap the
//! staged files into the override tree, or remove the override
//! tree so resolution falls through to the bundled binary.

#[cfg(test)]
mod tests;

use super::commit::{
    OperationPorts, bound_override_executable, check_blockers, critical_session, fail_session,
    remove_override_tree, rollback_funnel, swap_staged,
};
use super::download::{PrepareError, prepare_staged};
use super::journal::{
    ActiveOrigin, ActiveRecord, Journal, JournalPhase, delete_journal, updater_paths,
    write_active_record, write_journal,
};
use super::release::{
    ReleaseSource, VersionRelation, bundled_relation, find_checksum_asset, resolve_assets,
};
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

/// The bundled binary an adopt commits to: resolved and hashed
/// by the adopt preflight before anything stops.
pub(crate) struct AdoptTarget {
    pub bundled_path: std::path::PathBuf,
    pub bundled_tag: String,
    pub bundled_sha256: String,
    /// The bound current version the user confirmed, rechecked
    /// at the funnel boundary before anything stops.
    pub expected_current_version: Option<String>,
}

/// The mutation the shared commit funnel applies after the
/// durable `swapped` journal marker. Everything else — backup,
/// journal, rebind, gate, rollback — is identical by construction.
pub(crate) enum CommitMutation<'a> {
    Install {
        request: &'a InstallRequest,
        staged: &'a super::download::StagedInstall,
    },
    Adopt {
        target: &'a AdoptTarget,
    },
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
    let _ = Box::pin(commit_mutation(
        app,
        state,
        session,
        ports,
        CommitMutation::Install {
            request: &request,
            staged: &staged,
        },
        &install_start_config,
        &install_start_runtime,
        &baseline_config,
    ))
    .await;
    let _ = tokio::fs::remove_dir_all(&staged.staging_dir).await;
}

// Why: every parameter is operation state the shared funnel
// genuinely needs; bundling them into a struct would widen the
// seam without hiding complexity.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn commit_mutation<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    mutation: CommitMutation<'_>,
    install_start_config: &Config,
    install_start_runtime: &crate::runtime_config::RuntimeContext,
    baseline_config: &Config,
) -> Result<(), ()> {
    let paths = updater_paths(&install_start_runtime.paths.memospot_data);
    let backups_dir = backups_dir_for(state, &install_start_runtime.paths.memospot_data);
    let (from_version, _) = current_version(state, &paths).await;
    let target_tag = match &mutation {
        CommitMutation::Install { request, .. } => request.tag.clone(),
        CommitMutation::Adopt { target } => target.bundled_tag.clone(),
    };
    let journal_noun = match &mutation {
        CommitMutation::Install { .. } => "install",
        CommitMutation::Adopt { .. } => "adopt",
    };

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

    // Adopt precondition recheck at the funnel boundary: the
    // bound binary must still be the executable override. Without
    // it, a bundled-origin adopt would back up the bundled binary
    // and any rollback would materialize that copy into the
    // override tree, shadowing every future bundled update.
    if let CommitMutation::Adopt { target } = &mutation {
        if !bound_override_executable(state, &paths) {
            fail_session(
                session,
                "adopt requires an installed override as the bound server; \
                 the bound server is not the installed override",
            );
            return Err(());
        }
        // The confirmed current version is rechecked at the
        // funnel boundary: a version that vanished or became
        // unparsable since preflight must not reach the backup
        // with a presence-only gate ahead of it.
        let (now_current, _) = current_version(state, &paths).await;
        let versions_known =
            bundled_relation(now_current.as_deref(), Some(target.bundled_tag.as_str()))
                != VersionRelation::Unknown;
        if !versions_known || now_current.as_ref() != target.expected_current_version.as_ref() {
            fail_session(
                session,
                "the current version changed since you reviewed it; \
                 review the versions again before adopting",
            );
            return Err(());
        }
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
        Some(target_tag.clone()),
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

    journal = Some(match &mutation {
        CommitMutation::Install { request, staged } => Journal {
            schema_version: super::journal::JOURNAL_SCHEMA_VERSION,
            phase: JournalPhase::BackedUp,
            backup_id: manifest.backup_id.clone(),
            safety_backup_id: None,
            backups_dir: backups_dir.clone(),
            database_file: install_start_runtime.paths.memos_db_file.clone(),
            override_binary: paths.active_binary.clone(),
            override_dist: paths.active_dist.clone(),
            target_binary_path: paths.active_binary.clone(),
            target_tag: request.tag.clone(),
            target_binary_sha256: staged.binary_sha256.clone(),
            backup_binary_sha256: manifest.binary.sha256.clone(),
            port: install_start_runtime.memos.port.unwrap_or_default(),
            source_repo: request.source.slug(),
            asset_name: staged.asset_name.clone(),
            binary_source: manifest.binary_source.clone(),
            origin: ActiveOrigin::Install,
            from_version: manifest.from_version.clone(),
        },
        CommitMutation::Adopt { target } => Journal {
            schema_version: super::journal::JOURNAL_SCHEMA_VERSION,
            phase: JournalPhase::BackedUp,
            backup_id: manifest.backup_id.clone(),
            safety_backup_id: None,
            backups_dir: backups_dir.clone(),
            database_file: install_start_runtime.paths.memos_db_file.clone(),
            override_binary: paths.active_binary.clone(),
            override_dist: paths.active_dist.clone(),
            target_binary_path: target.bundled_path.clone(),
            target_tag: target.bundled_tag.clone(),
            target_binary_sha256: target.bundled_sha256.clone(),
            backup_binary_sha256: manifest.binary.sha256.clone(),
            port: install_start_runtime.memos.port.unwrap_or_default(),
            source_repo: String::new(),
            asset_name: String::new(),
            binary_source: crate::paired_backup::BinarySource::default(),
            origin: ActiveOrigin::Adopt,
            from_version: manifest.from_version.clone(),
        },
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
                    "could not write the {journal_noun} journal ({error}); the paired backup \
                     {} was retained and the previous server state was restored",
                    manifest.backup_id
                ),
            ),
            Err(restart_error) => critical_session(
                state,
                session,
                format!(
                    "could not write the {journal_noun} journal ({error}); \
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
                    format!("could not write the {journal_noun} journal ({error})"),
                );
            }
            // Marker write failed, so the on-disk journal is
            // still `backed_up` and auto-clearable: not recovery-required.
            Err(restart_error) => critical_session(
                state,
                session,
                format!(
                    "could not write the {journal_noun} journal ({error}); \
                     restarting the previous server failed: {restart_error}"
                ),
                false,
            ),
        }
        return Err(());
    }

    session.set_phase(super::session::OperationPhase::Swapping);
    let mutation_result: Result<(), String> = match &mutation {
        CommitMutation::Install { request, staged } => {
            match swap_staged(&paths, staged).await {
                Ok(()) => {
                    let record = ActiveRecord {
                        tag: request.tag.clone(),
                        source_repo: request.source.slug(),
                        asset_name: staged.asset_name.clone(),
                        binary_sha256: staged.binary_sha256.clone(),
                        installed_at: jiff::Timestamp::now().to_string(),
                        origin: ActiveOrigin::Install,
                    };
                    write_active_record(&paths, &record).await.map_err(|error| {
                        format!("could not write the active install record: {error}")
                    })
                }
                Err(error) => Err(format!("swap failed: {error}")),
            }
        }
        CommitMutation::Adopt { .. } => {
            // Rechecked immediately before the tree is removed: an
            // override deleted or made unusable mid-flight must
            // route into rollback, never a silent no-op removal.
            if !bound_override_executable(state, &paths) {
                Err("the installed override changed during adopt; the previous \
                     server pair will be restored"
                    .to_string())
            } else {
                remove_override_tree(&paths).await.map_err(|error| {
                    format!("could not remove the installed override: {error}")
                })
            }
        }
    };
    if let Err(detail) = mutation_result {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            detail,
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

    // The rebound bundled binary must be the candidate the
    // adopt preflight hashed and the journal names as its
    // target; a divergent resolution would make crash recovery
    // scan a path that never spawned.
    if let CommitMutation::Adopt { target } = &mutation
        && !crate::startup::same_path(&runtime.paths.memos_bin, &target.bundled_path)
    {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            format!(
                "resolved bundled binary {} differs from the verified \
                 candidate {}; the previous pair will be restored",
                runtime.paths.memos_bin.display(),
                target.bundled_path.display()
            ),
        )
        .await;
        return Err(());
    }

    // A bundled tag in the non-embedded range must still resolve
    // a dist at the rebound runtime, not only at the preflight
    // hypothetical: a saved working-directory change since
    // preflight can leave the database gate green with no dist.
    if let CommitMutation::Adopt { target } = &mutation
        && super::adopt::bundled_tag_needs_dist(&target.bundled_tag)
        && crate::managed_server::effective_dist_dir(&runtime).is_none()
    {
        rollback_funnel(
            app,
            state,
            session,
            ports,
            journal.clone(),
            install_start_config,
            format!(
                "bundled Memos {} has no frontend dist folder at the \
                 rebound working directory; the previous pair will be restored",
                target.bundled_tag
            ),
        )
        .await;
        return Err(());
    }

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
        Some(target_tag.as_str()),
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
                "the new Memos server is healthy but the {journal_noun} journal could not \
                 be deleted ({error}); recovery is required"
            ),
            true,
        );
        return Err(());
    }

    absorb_probed_baseline(state, ports.whole.is_debug, install_start_config, &runtime).await;
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    session.log(format!(
        "Memos server now serving {reported} (backup {})",
        manifest.backup_id
    ));
    session.succeed(Some(reported), Some(manifest.backup_id.clone()));
    Ok(())
}
