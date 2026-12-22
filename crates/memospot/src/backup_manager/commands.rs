//! Tauri commands for the `backup-manager` window.
//!
//! Every command here is label-gated to that window, except
//! `open_backup_manager`, which only the settings and
//! server-updater windows may call. Long operations claim the
//! single-flight operation lock synchronously — busy is an
//! immediate typed rejection — then run on a spawned operation
//! thread with a large stack, emitting `backup-manager-state`
//! snapshots to the window as they go.

#[cfg(test)]
mod tests;

pub(crate) use super::dto::BackupManagerDisabledReason;

use super::dto::BackupKind;
use super::operations::{
    run_create_body, run_delete_body, run_restore_database_body, run_restore_paired_body,
    run_verify_body,
};
use super::session::{BackupManagerSession, ManagerOperationKind};
use crate::remote::ServerTarget;
use crate::runtime_config::AppState;
use crate::server_updater::journal::updater_paths;
use crate::whole_server::{ProductionBudgetedReady, WholeServerPorts, backups_dir_for};
use log::warn;
use tauri::{AppHandle, Emitter, Runtime, State, Webview};

fn require_manager_window<R: Runtime>(webview: &Webview<R>) -> Result<(), String> {
    let caller = webview.label();
    if caller != crate::window::Window::BackupManager.as_str() {
        warn!("rejected backup manager command from window `{caller}`");
        return Err(
            "backup manager commands are only accepted from the backup manager window"
                .to_string(),
        );
    }
    Ok(())
}

/// Emit state snapshots to the manager window until the session
/// reaches a terminal phase. Replays on revision change; a
/// bounded wait guarantees the terminal snapshot is delivered
/// even if a notification raced registration.
async fn watch_session<R: Runtime>(
    app: AppHandle<R>,
    session: BackupManagerSession,
    captured_operation_id: u64,
) {
    let mut last_revision: Option<u64> = None;
    loop {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(250), session.changed())
            .await;
        let snapshot = session.snapshot();
        if last_revision != Some(snapshot.revision) {
            last_revision = Some(snapshot.revision);
            let _ = app.emit_to(
                crate::window::Window::BackupManager.as_str(),
                "backup-manager-state",
                &snapshot,
            );
        }
        // Finish only on a terminal state belonging to an
        // operation begun after this watcher spawned (operation
        // identity, not revision ordering).
        if snapshot.phase.is_terminal() && snapshot.operation_id > captured_operation_id {
            break;
        }
    }
}

/// Spawn an operation whose session was already claimed at
/// command entry (`captured_operation_id` sampled before that
/// claim, so the watcher's terminal break can fire). Mutating
/// operations pass `Some(guard)` holding the operation lock for
/// the thread's lifetime; verify passes `None` — it is
/// read-only toward the server and must stay available while
/// the recovery retry holds the lock.
fn spawn_operation<R: Runtime, Fut>(
    app: AppHandle<R>,
    state: AppState,
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    captured_operation_id: u64,
    operation: impl FnOnce(AppHandle<R>, AppState, WholeServerPorts<R>) -> Fut + Send + 'static,
) where
    Fut: std::future::Future<Output = ()> + Send + 'static,
    R: 'static,
{
    let session = state.backup_manager.clone();
    let spawn_failure_session = session.clone();
    // The watcher is detached: it terminates on the operation's
    // terminal snapshot (the session was claimed before spawn,
    // so the identity already advanced past the captured one).
    // Failure paths record the terminal state first and let the
    // watcher emit it and exit on its own — aborting it would
    // drop the terminal event and strand the UI on the last
    // active phase.
    tauri::async_runtime::spawn(watch_session(
        app.clone(),
        session.clone(),
        captured_operation_id,
    ));
    let session_ = session.clone();
    let spawned = std::thread::Builder::new()
        .name("backup-manager-operation".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let _guard = guard;
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tauri::async_runtime::block_on(async move {
                    let ports = WholeServerPorts {
                        ready: std::sync::Arc::new(ProductionBudgetedReady),
                        probe_port: std::sync::Arc::new(portpicker::find_free_port),
                        is_debug: cfg!(debug_assertions),
                    };
                    operation(app, state, ports).await;
                });
            }));
            if caught.is_err() {
                session_.fail("the backup manager operation failed internally");
            }
        });
    if let Err(error) = spawned {
        spawn_failure_session.fail(format!(
            "could not start the backup manager operation: {error}"
        ));
    }
}

/// Claim the manager session synchronously at command entry:
/// a busy session is an immediate typed rejection here, never
/// a clobbered snapshot from a spawned thread. Returns the
/// operation identity sampled before the claim for the watcher.
fn claim_session(
    state: &AppState,
    kind: super::session::ManagerOperationKind,
) -> Result<u64, String> {
    let captured = state.backup_manager.snapshot().operation_id;
    state.backup_manager.begin(kind)?;
    Ok(captured)
}

fn try_claim(state: &AppState) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
    state
        .server_operation_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| "another Memos server operation is already in progress".to_string())
}

/// Open the backup-manager window. Only the settings and
/// server-updater windows may call this; opening never closes
/// the caller window.
#[tauri::command]
pub fn open_backup_manager<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
) -> Result<(), String> {
    let caller = webview.label();
    if caller != crate::window::Window::Settings.as_str()
        && caller != crate::window::Window::ServerUpdater.as_str()
    {
        warn!("rejected open_backup_manager from window `{caller}`");
        return Err(
            "the backup manager can only be opened from Settings or the server updater"
                .to_string(),
        );
    }
    crate::window::open_backup_manager_window(app);
    Ok(())
}

#[tauri::command]
pub async fn get_backup_manager_state<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<super::dto::BackupManagerState, String> {
    require_manager_window(&webview)?;
    let bound = state.runtime_snapshot();
    let paths = updater_paths(&bound.paths.memospot_data);
    let (version, _) = crate::whole_server::current_version(&state, &paths).await;
    let saved = state.config.snapshot().current;
    let disabled_reason = if state.is_server_recovery_required() {
        Some(BackupManagerDisabledReason::RecoveryRequired)
    } else if !crate::runtime_config::store::is_local_intended(&saved)
        || matches!(bound.active_server.target, ServerTarget::Remote { .. })
    {
        Some(BackupManagerDisabledReason::RemoteTarget)
    } else if !bound.active_server.target.is_managed() {
        Some(BackupManagerDisabledReason::NotManagedTarget)
    } else {
        None
    };
    let session = state.backup_manager.snapshot();
    Ok(super::dto::BackupManagerState {
        disabled_reason,
        recovery_required: state.is_server_recovery_required(),
        demo_mode: bound.memos.demo == Some(true)
            || bound.memos.mode.as_deref() == Some("demo"),
        current_version: version,
        current_database_file: bound
            .paths
            .memos_db_file
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        active_operation: (session.phase != super::session::ManagerOperationPhase::Idle
            || session.kind.is_some())
        .then_some(session),
    })
}

#[tauri::command]
pub async fn list_backups<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<Vec<super::dto::BackupEntry>, String> {
    require_manager_window(&webview)?;
    let bound = state.runtime_snapshot();
    let paths = updater_paths(&bound.paths.memospot_data);
    let journal_ids = super::operations::journal_ids(&paths).await;
    let backups_dir = backups_dir_for(&state, &bound.paths.memospot_data);
    let listed = super::listing::list_backups_unified(&backups_dir, &journal_ids).await?;
    Ok(listed.into_iter().map(|entry| entry.entry).collect())
}

#[tauri::command]
pub async fn create_backup<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_manager_window(&webview)?;
    let guard = try_claim(&state)?;
    let captured = claim_session(&state, ManagerOperationKind::Create)?;
    spawn_operation(
        app,
        (*state).clone(),
        Some(guard),
        captured,
        |app, state, ports| {
            let session_ = state.backup_manager.clone();
            async move {
                run_create_body(&app, &state, &session_, &ports).await;
            }
        },
    );
    Ok(())
}

#[tauri::command]
pub async fn restore_backup<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    backup_id: String,
) -> Result<(), String> {
    require_manager_window(&webview)?;
    let guard = try_claim(&state)?;
    // Peek the fresh listing to pick the restore kind before
    // claiming the session; an unreadable listing is a typed
    // rejection here, never a session failure without a claim.
    let bound = state.runtime_snapshot();
    let paths = updater_paths(&bound.paths.memospot_data);
    let backups_dir = backups_dir_for(&state, &bound.paths.memospot_data);
    let listed = super::listing::list_backups_unified(
        &backups_dir,
        &super::operations::journal_ids(&paths).await,
    )
    .await?;
    let kind = match super::listing::resolve_listed(&listed, &backup_id) {
        Some(entry) if entry.entry.kind == BackupKind::PreMigration => {
            ManagerOperationKind::RestoreDatabase
        }
        _ => ManagerOperationKind::RestorePaired,
    };
    let captured = claim_session(&state, kind)?;
    match kind {
        ManagerOperationKind::RestoreDatabase => {
            spawn_operation(
                app,
                (*state).clone(),
                Some(guard),
                captured,
                move |app, state, ports| {
                    let session_ = state.backup_manager.clone();
                    async move {
                        run_restore_database_body(&app, &state, &session_, &ports, &backup_id)
                            .await;
                    }
                },
            );
        }
        _ => {
            spawn_operation(
                app,
                (*state).clone(),
                Some(guard),
                captured,
                move |app, state, ports| {
                    let session_ = state.backup_manager.clone();
                    async move {
                        run_restore_paired_body(&app, &state, &session_, &ports, &backup_id)
                            .await;
                    }
                },
            );
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn delete_backup<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    backup_id: String,
) -> Result<(), String> {
    require_manager_window(&webview)?;
    let guard = try_claim(&state)?;
    let captured = claim_session(&state, ManagerOperationKind::Delete)?;
    spawn_operation(
        app,
        (*state).clone(),
        Some(guard),
        captured,
        move |app, state, ports| {
            let session_ = state.backup_manager.clone();
            async move {
                run_delete_body(&app, &state, &session_, &ports, &backup_id).await;
            }
        },
    );
    Ok(())
}

#[tauri::command]
pub async fn verify_backup<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    backup_id: String,
) -> Result<(), String> {
    require_manager_window(&webview)?;
    // Verify is read-only toward the server and stays
    // available while recovery-required blocks mutations —
    // including during the recovery retry itself — so it
    // claims only the manager session, never the operation
    // lock. The synchronous session claim is what serializes
    // it against create/restore/delete.
    let captured = claim_session(&state, ManagerOperationKind::Verify)?;
    spawn_operation(
        app,
        (*state).clone(),
        None,
        captured,
        move |_app, state, _ports| {
            let session_ = state.backup_manager.clone();
            async move {
                run_verify_body(&state, &session_, &backup_id).await;
            }
        },
    );
    Ok(())
}

#[tauri::command]
pub async fn cancel_backup_operation<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_manager_window(&webview)?;
    state.backup_manager.signal_cancel();
    Ok(())
}
