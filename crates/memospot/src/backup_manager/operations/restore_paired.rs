//! Undoable paired restore.

use super::super::dto::BackupKind;
use super::super::session::{BackupManagerSession, ManagerOperationPhase};
use super::{
    PreparedRestore, capture, check_mutation_gates, critical_session, ensure_no_journal,
    fail_session, funnel_to_safety, pin_bound_db, prepare_restore, rebind_start_and_absorb,
    resolve_entry,
};
use crate::paired_backup::{RestoreDestination, restore_paired_backup, verify_paired_backup};
use crate::runtime_config::AppState;
use crate::server_updater::journal::{delete_journal, rolling_back_journal};
use crate::whole_server::{
    WholeServerPorts, binary_path_is_set, cancel_requested, config_binary_path_is_set,
    rewrite_active_from_manifest,
};

/// Restore one paired backup (for a session already claimed
/// by the command entry or a test claim), undoable via the
/// automatic safety pair. Pre-stop gates refuse named reasons
/// before anything stops; post-stop failures funnel to the
/// safety pair under a journal naming it.
pub(crate) async fn run_restore_paired_body<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    backup_id: &str,
) {
    let ctx = match capture(app, state, ports.is_debug).await {
        Ok(ctx) => ctx,
        Err(error) => return fail_session(session, error),
    };
    if config_binary_path_is_set(&ctx.op_config) {
        return fail_session(
            session,
            "a custom Memos binary path is configured; \
             clear it in Settings to restore a paired backup",
        );
    }
    if let Err(error) = check_mutation_gates(state, &ctx).and_then(|()| pin_bound_db(&ctx)) {
        return fail_session(session, error);
    }
    if let Err(error) = ensure_no_journal(&ctx).await {
        return fail_session(session, error);
    }
    let target = match resolve_entry(&ctx, backup_id).await {
        Ok(entry) => entry,
        Err(error) => return fail_session(session, error),
    };
    if target.entry.kind == BackupKind::PreMigration {
        return fail_session(
            session,
            format!(
                "backup {backup_id} is a database-only backup; use its database-only restore"
            ),
        );
    }
    let Some(manifest) = target.manifest.clone() else {
        return fail_session(
            session,
            format!(
                "backup {backup_id} cannot be restored: {}",
                target
                    .entry
                    .unrestorable_reason
                    .as_deref()
                    .unwrap_or("unreadable")
            ),
        );
    };
    if !crate::startup::same_path(&manifest.source_db_path, &ctx.op_db) {
        return fail_session(
            session,
            format!(
                "backup {backup_id} was taken from a different database ({} instead of {}); \
                 refusing to relocate it",
                manifest.source_db_path.display(),
                ctx.op_db.display()
            ),
        );
    }
    if let Err(error) = verify_paired_backup(&target.path).await {
        return fail_session(
            session,
            format!(
                "backup {backup_id} failed verification ({error}); the running server is untouched"
            ),
        );
    }
    if cancel_requested(state, session) {
        session.cancelled();
        return;
    }

    let target_id = target.entry.id.clone();
    // Boxed at the spine seams: the nested poll chain otherwise
    // overflows the default worker stack on long restore paths.
    let prepared = Box::pin(prepare_restore(
        app,
        state,
        session,
        ports,
        &ctx,
        |safety| {
            let mut journal = rolling_back_journal(
                &manifest,
                &ctx.backups_dir,
                &ctx.paths,
                ctx.bound.memos.port.unwrap_or_default(),
                ctx.version.clone(),
                ctx.paths.active_binary.clone(),
            );
            journal.backup_id = target_id.clone();
            journal.safety_backup_id = Some(safety.backup_id.clone());
            journal.database_file = ctx.op_db.clone();
            journal
        },
    ))
    .await;
    let Some(PreparedRestore {
        proof,
        safety,
        journal,
    }) = prepared
    else {
        return;
    };
    let mut journal = journal;

    session.set_phase(ManagerOperationPhase::Restoring);
    if let Err(error) = restore_paired_backup(
        &target.path,
        &RestoreDestination {
            database_path: ctx.op_db.clone(),
            override_binary_path: ctx.paths.active_binary.clone(),
            override_dist_path: ctx.paths.active_dist.clone(),
        },
        proof,
    )
    .await
    {
        return Box::pin(funnel_to_safety(
            app,
            state,
            session,
            ports,
            &ctx,
            &safety,
            format!("paired restore failed: {error}"),
        ))
        .await;
    }

    if binary_path_is_set(state) {
        return Box::pin(funnel_to_safety(
            app,
            state,
            session,
            ports,
            &ctx,
            &safety,
            "a custom Memos binary path was configured during the restore".to_string(),
        ))
        .await;
    }

    let reported = match Box::pin(rebind_start_and_absorb(
        app,
        state,
        session,
        ports,
        &ctx,
        &mut journal,
        manifest.from_version.as_deref(),
        true,
    ))
    .await
    {
        Ok(reported) => reported,
        Err(reason) => {
            return Box::pin(funnel_to_safety(
                app, state, session, ports, &ctx, &safety, reason,
            ))
            .await;
        }
    };

    if let Err(error) = rewrite_active_from_manifest(&ctx.paths, &manifest).await {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return critical_session(
            state,
            session,
            format!(
                "the restored Memos server is serving but the active record could not \
                 be rewritten ({error}); recovery is required"
            ),
            true,
        );
    }
    if let Err(error) = delete_journal(&ctx.paths).await {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return critical_session(
            state,
            session,
            format!(
                "the restored Memos server is serving but the restore journal could not \
                 be deleted ({error}); recovery is required"
            ),
            true,
        );
    }
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    session.log(format!(
        "restored {} (safety backup {})",
        target.entry.id, safety.backup_id
    ));
    session.succeed(
        Some(reported),
        Some(target.entry.id.clone()),
        Some(safety.backup_id.clone()),
    );
}
