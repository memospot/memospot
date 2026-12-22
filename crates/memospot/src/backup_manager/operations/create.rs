//! Manual paired backup creation.

use super::super::session::BackupManagerSession;
use super::{
    OpContext, capture, check_mutation_gates, critical_session, fail_session, pin_bound_binary,
    pin_bound_db, record_spawn_failure, restart_old, stop_or_report,
};
use crate::runtime_config::AppState;
use crate::whole_server::{
    LegPhase, WholeServerPorts, absorb_probed_baseline, cancel_requested, create_backup,
    probe_and_rebind, start_and_gate, stop_with_proof,
};

/// A create whose backup landed but whose restart failed:
/// try to serve the previous snapshot again first (rebinding
/// it back when the failed rebind already flipped the bound
/// runtime); only when that also fails is the spawn failure
/// recorded for the loader. No journal is involved either
/// way. When the rebind had already landed on the candidate
/// runtime and that runtime is serving again, absorb its
/// probed baseline and reconnect windows like the success
/// tail, so the persisted probed port does not leave the
/// next save reporting a spurious restart.
// Why: the rollback state (rebind-back / absorb / probed port)
// is meaningful only as a bundle for these three call sites;
// bundling it into a struct would not hide complexity.
#[allow(clippy::too_many_arguments)]
async fn fail_create_restart<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    ctx: &OpContext,
    backup_id: &str,
    detail: String,
    rebind_back: bool,
    absorb_candidate: bool,
    probed_port: Option<u16>,
) {
    if rebind_back {
        state.rebind_runtime(ctx.bound.clone());
    }
    match restart_old(app, state, session, ports, ctx, true).await {
        Ok(_) => {
            // A rebind that already persisted its probed port
            // but is being rolled back to the bound snapshot
            // must hand the persisted port back, or current
            // config, runtime, and baseline disagree.
            if let Some(probed) = probed_port {
                let mut snapshot = ctx.op_config.clone();
                snapshot.memos.port = Some(probed);
                crate::whole_server::persist_probed_port(
                    state,
                    ports.is_debug,
                    &snapshot,
                    ctx.bound.memos.port.unwrap_or_default(),
                )
                .await;
            }
            if absorb_candidate {
                absorb_probed_baseline(
                    state,
                    ports.is_debug,
                    &ctx.op_config,
                    &state.runtime_snapshot(),
                )
                .await;
            }
            // Windows were reconnected by restart_old itself.
            session.log(detail.clone());
            session.fail_with_backups(
                format!(
                    "{detail}; backup {backup_id} was retained and the previous \
                     server state was restored"
                ),
                Some(backup_id.to_string()),
                None,
            );
        }
        Err(restart_error) => {
            record_spawn_failure(
                state,
                ctx,
                backup_id,
                &format!("{detail}; restarting the previous server failed: {restart_error}"),
            );
            session.log(detail.clone());
            session.fail_with_backups(
                format!(
                    "{detail}; restarting the previous server failed: {restart_error}; \
                     backup {backup_id} was retained"
                ),
                Some(backup_id.to_string()),
                None,
            );
        }
    }
}

/// Create a manual paired backup of the current pair (for a
/// session already claimed by the command entry or a test
/// claim). A previously running server restarts afterwards; a
/// stopped one stays stopped. Cancelling after the stop still
/// finishes the backup and restarts a previously running server.
pub(crate) async fn run_create_body<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
) {
    let ctx = match capture(app, state, ports.is_debug).await {
        Ok(ctx) => ctx,
        Err(error) => return fail_session(session, error),
    };
    if let Err(error) = check_mutation_gates(state, &ctx)
        .and_then(|()| pin_bound_db(&ctx))
        .and_then(|()| pin_bound_binary(&ctx))
    {
        return fail_session(session, error);
    }
    if cancel_requested(state, session) {
        session.cancelled();
        return;
    }
    let stop = stop_with_proof(
        state,
        session,
        &ctx.bound.paths.memos_db_file,
        LegPhase::Stopping,
    )
    .await;
    let Some((_, was_running)) = stop_or_report(app, state, session, ports, &ctx, stop).await
    else {
        return;
    };

    let manifest = match create_backup(
        session,
        &ctx.bound,
        &ctx.backups_dir,
        ctx.version.clone(),
        ctx.version.clone(),
    )
    .await
    {
        Ok(manifest) => manifest,
        Err(error) => {
            return match restart_old(app, state, session, ports, &ctx, was_running).await {
                Ok(_) => fail_session(
                    session,
                    format!("backup failed ({error}); the previous server state was restored"),
                ),
                Err(restart_error) => critical_session(
                    state,
                    session,
                    format!(
                        "backup failed ({error}); restarting the previous server failed: {restart_error}"
                    ),
                    false,
                ),
            };
        }
    };
    session.log(format!("paired backup {}", manifest.backup_id));

    if !was_running {
        session.succeed(ctx.version.clone(), Some(manifest.backup_id.clone()), None);
        return;
    }

    let runtime = match probe_and_rebind(app, state, ports, &ctx.op_config).await {
        Ok(runtime) => runtime,
        Err(error) => {
            return fail_create_restart(
                app,
                state,
                session,
                ports,
                &ctx,
                &manifest.backup_id,
                error,
                false,
                false,
                None,
            )
            .await;
        }
    };
    if !crate::startup::same_path(&runtime.paths.memos_db_file, &ctx.bound.paths.memos_db_file)
    {
        return fail_create_restart(
            app,
            state,
            session,
            ports,
            &ctx,
            &manifest.backup_id,
            format!(
                "restart rebind resolved {} instead of the backed-up database {}",
                runtime.paths.memos_db_file.display(),
                ctx.bound.paths.memos_db_file.display()
            ),
            true,
            false,
            runtime.memos.port,
        )
        .await;
    }
    let reported = match start_and_gate(
        app,
        state,
        session,
        ports,
        &runtime,
        &ctx.baseline,
        ctx.version.as_deref(),
        false,
        (LegPhase::Starting, LegPhase::HealthChecking),
    )
    .await
    {
        Ok(reported) => reported,
        Err(detail) => {
            let stop_outcome = state.managed_memos_server.stop_for_restart().await;
            // Only restart when the stop proved the candidate
            // stopped (a survivor or unverified refusal leaves
            // ownership unresolved — spawning again could run
            // two servers on one database, mirroring
            // server_restart's rollback funnel).
            if matches!(
                stop_outcome,
                crate::managed_server::StopOutcome::SurvivorPossible
                    | crate::managed_server::StopOutcome::UnverifiedRefused
            ) {
                record_spawn_failure(state, &ctx, &manifest.backup_id, &detail);
                session.log(detail.clone());
                session.fail_with_backups(
                    format!(
                        "{detail}; the restarted server could not be stopped \
                         reliably; backup {} was retained",
                        manifest.backup_id
                    ),
                    Some(manifest.backup_id.clone()),
                    None,
                );
                return;
            }
            return fail_create_restart(
                app,
                state,
                session,
                ports,
                &ctx,
                &manifest.backup_id,
                detail,
                false,
                true,
                None,
            )
            .await;
        }
    };
    absorb_probed_baseline(state, ports.is_debug, &ctx.op_config, &runtime).await;
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    session.succeed(Some(reported), Some(manifest.backup_id.clone()), None);
}
