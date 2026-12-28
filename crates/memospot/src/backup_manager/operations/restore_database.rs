//! Database-only pre-migration restore.

use super::super::dto::BackupKind;
use super::super::session::{BackupManagerSession, ManagerOperationPhase};
use super::{
    PreparedRestore, capture, check_mutation_gates, critical_session, ensure_no_journal,
    fail_session, funnel_to_safety, pin_bound_binary, pin_bound_db, prepare_restore,
    rebind_start_and_absorb, remove_staging, resolve_entry,
};
use crate::paired_backup::{
    check_database_integrity, extract_database_backup, restore_database_backup,
};
use crate::runtime_config::AppState;
use crate::server_restart::effective_snapshot;
use crate::server_updater::journal::{delete_journal, rolling_back_journal};
use crate::whole_server::{WholeServerPorts, cancel_requested, config_binary_path_is_set};

/// Restore one pre-migration database backup: validate and
/// integrity-check the extracted set before stopping, install
/// only the database set (binary and `active.json` untouched
/// on success), and funnel to the full safety pair on failure.
/// Refused outright in demo mode, where the start leg purges
/// demo databases at every start. Extraction stages under the
/// updater staging directory so the startup sweep reclaims
/// crash-orphaned copies. Runs for a session already claimed
/// by the command entry or a test claim.
pub(crate) async fn run_restore_database_body<R: tauri::Runtime>(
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
             clear it in Settings to restore a database backup",
        );
    }
    let effective = effective_snapshot(&ctx.op_config, ports.is_debug);
    if effective.memos.demo == Some(true) || effective.memos.mode.as_deref() == Some("demo") {
        return fail_session(
            session,
            "database-only restore is refused in demo mode: \
             the demo database is removed at every demo start",
        );
    }
    if let Err(error) = check_mutation_gates(state, &ctx)
        .and_then(|()| pin_bound_db(&ctx))
        .and_then(|()| pin_bound_binary(&ctx))
    {
        return fail_session(session, error);
    }
    if let Err(error) = ensure_no_journal(&ctx).await {
        return fail_session(session, error);
    }
    let target = match resolve_entry(&ctx, backup_id).await {
        Ok(entry) => entry,
        Err(error) => return fail_session(session, error),
    };
    if target.entry.kind != BackupKind::PreMigration {
        return fail_session(
            session,
            format!("backup {backup_id} is not a database-only backup"),
        );
    }

    let staging_dir = ctx
        .paths
        .staging_dir
        .join(format!("backup-manager-{}", uuid::Uuid::new_v4().simple()));
    let extracted = match extract_database_backup(&target.path, &staging_dir).await {
        Ok(extracted) => extracted,
        Err(error) => {
            remove_staging(&staging_dir).await;
            return fail_session(
                session,
                format!(
                    "backup {backup_id} could not be read ({error}); the running server is untouched"
                ),
            );
        }
    };
    if let Err(error) = check_database_integrity(&extracted).await {
        remove_staging(&staging_dir).await;
        return fail_session(
            session,
            format!(
                "backup database failed its integrity check ({error}); the running server is untouched"
            ),
        );
    }
    if cancel_requested(state, session) {
        remove_staging(&staging_dir).await;
        session.cancelled();
        return;
    }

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
                safety,
                &ctx.backups_dir,
                &ctx.paths,
                ctx.bound.memos.port.unwrap_or_default(),
                ctx.version.clone(),
                // Database-only restore never swaps the binary:
                // the spawned target is the bound binary, which
                // may live outside the override tree.
                ctx.bound.paths.memos_bin.clone(),
            );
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
        remove_staging(&staging_dir).await;
        return;
    };
    let mut journal = journal;

    session.set_phase(ManagerOperationPhase::Restoring);
    let install = restore_database_backup(&extracted, &ctx.op_db, proof).await;
    remove_staging(&staging_dir).await;
    if let Err(error) = install {
        return Box::pin(funnel_to_safety(
            app,
            state,
            session,
            ports,
            &ctx,
            &safety,
            format!("database install failed: {error}"),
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
        ctx.version.as_deref(),
        false,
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

    if let Err(error) = delete_journal(&ctx.paths).await {
        crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
        return critical_session(
            state,
            session,
            format!(
                "the restored database is serving but the restore journal could not \
                 be deleted ({error}); recovery is required and its retry will undo \
                 this database restore by restoring the safety paired backup"
            ),
            true,
        );
    }
    crate::server_restart::reconcile_windows(app, &state.runtime_snapshot()).await;
    session.log(format!(
        "database-only restore from {} complete; binary and active record unchanged \
         (safety backup {})",
        target.entry.id, safety.backup_id
    ));
    session.succeed(Some(reported), None, Some(safety.backup_id.clone()));
}
