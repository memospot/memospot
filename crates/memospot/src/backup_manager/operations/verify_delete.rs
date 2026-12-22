//! Per-entry verification and guarded deletion.

use super::super::dto::BackupKind;
use super::super::listing::{list_backups_unified, resolve_listed};
use super::super::session::{BackupManagerSession, VerificationSnapshot};
use super::{fail_session, not_managed_reason};
use crate::paired_backup::{verify_database_backup, verify_paired_backup};
use crate::runtime_config::AppState;
use crate::server_updater::journal::{JournalRead, read_journal, updater_paths};
use crate::whole_server::{WholeServerPorts, backups_dir_for};
use config::Config;

/// Verify one backup (for a session already claimed by the
/// command entry or a test claim) without stopping the
/// server: full hash verification for paired backups,
/// archive/entry readability for pre-migration zips. The
/// outcome is per-entry evidence only; restores always
/// re-verify.
pub(crate) async fn run_verify_body(
    state: &AppState,
    session: &BackupManagerSession,
    backup_id: &str,
) {
    let bound = state.runtime_snapshot();
    let backups_dir = backups_dir_for(state, &bound.paths.memospot_data);
    let listed = match list_backups_unified(&backups_dir, &[]).await {
        Ok(listed) => listed,
        Err(error) => return fail_session(session, error),
    };
    let Some(entry) = resolve_listed(&listed, backup_id).cloned() else {
        let detail = format!("backup {backup_id} no longer exists; refresh the list");
        session.record_verification(VerificationSnapshot {
            backup_id: backup_id.to_string(),
            ok: false,
            detail,
        });
        session.succeed(None, Some(backup_id.to_string()), None);
        return;
    };
    let verification = match entry.entry.kind {
        BackupKind::PreMigration => match verify_database_backup(&entry.path).await {
            Ok(set) => VerificationSnapshot {
                backup_id: backup_id.to_string(),
                ok: true,
                detail: format!(
                    "archive readable: {}{}",
                    set.db_file_name,
                    match (set.has_wal, set.has_shm) {
                        (true, true) => " with wal and shm",
                        (true, false) => " with wal",
                        (false, true) => " with shm",
                        (false, false) => "",
                    }
                ),
            },
            Err(error) => VerificationSnapshot {
                backup_id: backup_id.to_string(),
                ok: false,
                detail: error.to_string(),
            },
        },
        BackupKind::Paired | BackupKind::Corrupt => {
            match verify_paired_backup(&entry.path).await {
                Ok(manifest) => VerificationSnapshot {
                    backup_id: backup_id.to_string(),
                    ok: true,
                    detail: format!(
                        "hashes verified for {} (mode {}, {} to {})",
                        manifest.backup_id,
                        manifest.mode,
                        manifest.from_version.as_deref().unwrap_or("unknown"),
                        manifest.to_version.as_deref().unwrap_or("unknown")
                    ),
                },
                Err(error) => VerificationSnapshot {
                    backup_id: backup_id.to_string(),
                    ok: false,
                    detail: error.to_string(),
                },
            }
        }
    };
    session.record_verification(verification);
    session.succeed(None, Some(backup_id.to_string()), None);
}

/// Delete one backup (for a session already claimed by the
/// command entry or a test claim). The caller holds the
/// operation lock for the whole removal; journal-referenced
/// backups and any delete under recovery-required or a remote
/// target refuse.
pub(crate) async fn run_delete_body<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &BackupManagerSession,
    ports: &WholeServerPorts<R>,
    backup_id: &str,
) {
    if state.is_server_recovery_required() {
        return fail_session(
            session,
            "deletion is refused while Memos server recovery is required",
        );
    }
    if let Some(reason) = super::bound_mutation_refusal(state) {
        return fail_session(session, reason);
    }
    let bound = state.runtime_snapshot();
    let op_config: Config = (*state.config.snapshot().current).clone();
    let paths = updater_paths(&bound.paths.memospot_data);
    let backups_dir = backups_dir_for(state, &bound.paths.memospot_data);
    match crate::whole_server::resolve_config_paths(
        state,
        &op_config,
        ports.is_debug,
        &app.package_info().version.to_string(),
    ) {
        Ok((_, _, true)) => {}
        Ok(_) => return fail_session(session, not_managed_reason(&op_config)),
        Err(error) => return fail_session(session, error),
    }
    match read_journal(&paths).await {
        JournalRead::Corrupt { .. } => {
            return fail_session(
                session,
                "deletion is refused while the install journal is unreadable; \
                 recovery is required",
            );
        }
        JournalRead::Present(journal) => {
            if journal.backup_id == backup_id
                || journal.safety_backup_id.as_deref() == Some(backup_id)
            {
                return fail_session(
                    session,
                    format!(
                        "backup {backup_id} is referenced by the install journal \
                         and cannot be deleted"
                    ),
                );
            }
        }
        JournalRead::Missing => {}
    }
    let listed = match list_backups_unified(&backups_dir, &[]).await {
        Ok(listed) => listed,
        Err(error) => return fail_session(session, error),
    };
    let Some(entry) = resolve_listed(&listed, backup_id).cloned() else {
        return fail_session(
            session,
            format!("backup {backup_id} no longer exists; refresh the list"),
        );
    };
    let removal = if entry.entry.kind == BackupKind::PreMigration {
        tokio::fs::remove_file(&entry.path).await
    } else {
        tokio::fs::remove_dir_all(&entry.path).await
    };
    if let Err(error) = removal {
        return fail_session(
            session,
            format!("could not delete backup {backup_id} ({error})"),
        );
    }
    session.log(format!("deleted backup {backup_id}"));
    session.succeed(None, Some(backup_id.to_string()), None);
}
