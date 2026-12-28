//! Tauri commands for the `server-updater` window.
//!
//! Every command is label-gated to that window (the
//! `restart_memos_server` pattern). Long operations claim the
//! single-flight operation lock synchronously — busy is an
//! immediate typed rejection — then run on a spawned operation
//! thread with a large stack (the funnel's nested poll chain
//! overflows default worker stacks), emitting
//! `server-updater-state` snapshots to the window as they go.

#[cfg(test)]
mod tests;

mod dto;

pub(crate) use dto::{
    BackupSummary, CurrentServerInfo, DisabledReason, JournalSummary, ReleaseListEntry,
    ReleaseListPage, ResolveAssetResult, ServerUpdaterPreferences, ServerUpdaterState,
};

use super::adopt::{AdoptRequest, run_adopt};
use super::commit::{OperationPorts, check_blockers};
use super::github::{ProductionGitHub, ReleaseInfo};
use super::install::{InstallRequest, run_install};
use super::journal::{JournalRead, UpdaterPaths, read_journal, updater_paths};
use super::recovery::{run_manual_rollback, run_recover};
use super::release::{
    DEFAULT_PRESET, bundled_relation, parse_source, resolve_assets, version_relation,
};
use super::session::{OperationPhase, ServerUpdaterSession};
use crate::paired_backup::list_paired_backups;
use crate::remote::ServerTarget;
use crate::runtime_config::AppState;
use crate::startup::binary_origin;
use crate::user_path::is_executable_file;
use crate::whole_server::{
    ProductionBudgetedReady, WholeServerPorts, backups_dir_for, binary_path_is_set,
    current_version,
};
use crate::window::Window;
use config::Config;
use log::warn;
use tauri::{AppHandle, Emitter, Runtime, State, Webview};

fn require_updater_window<R: Runtime>(webview: &Webview<R>) -> Result<(), String> {
    let caller = webview.label();
    if caller != Window::ServerUpdater.as_str() {
        warn!("rejected server updater command from window `{caller}`");
        return Err(
            "server updater commands are only accepted from the server updater window"
                .to_string(),
        );
    }
    Ok(())
}

fn preferences_of(config: &Config) -> ServerUpdaterPreferences {
    let stored = config
        .memospot
        .server_updater
        .source
        .clone()
        .unwrap_or_default();
    let source = parse_source(&stored)
        .map(|source| source.slug())
        .unwrap_or_else(|_| DEFAULT_PRESET.to_string());
    ServerUpdaterPreferences {
        glob_override: config.memospot.server_updater.globs.get(&source).cloned(),
        source,
    }
}

async fn build_state(state: &AppState, paths: &UpdaterPaths) -> ServerUpdaterState {
    let bound = state.runtime_snapshot();
    let (version, version_source) = current_version(state, paths).await;
    let journal = match read_journal(paths).await {
        JournalRead::Present(journal) => Some(JournalSummary {
            phase: Some(journal.phase),
            backup_id: journal.backup_id.clone(),
            target_tag: journal.target_tag.clone(),
            port: journal.port,
            corrupt: false,
        }),
        JournalRead::Corrupt { .. } => Some(JournalSummary {
            phase: None,
            backup_id: String::new(),
            target_tag: String::new(),
            port: 0,
            corrupt: true,
        }),
        JournalRead::Missing => None,
    };
    let backups_dir = backups_dir_for(state, &bound.paths.memospot_data);
    let latest_backup = list_paired_backups(&backups_dir)
        .ok()
        .and_then(|listings| listings.into_iter().next())
        .map(|listing| BackupSummary {
            backup_id: listing.backup_id,
            created_at: listing.created_at,
            from_version: listing.from_version,
            to_version: listing.to_version,
            restorable: listing.restorable,
        });
    let session = state.server_updater.snapshot();
    // Drift is only claimed against a managed bound version: a
    // remote or invalid target has no bound local version to
    // compare, whatever leftover records say.
    let bundled_version = crate::startup::BUNDLED_MEMOS_VERSION.map(str::to_string);
    let gated_current = matches!(bound.active_server.target, ServerTarget::Managed { .. })
        .then_some(version.as_deref())
        .flatten();
    let bundled_relation = bundled_relation(gated_current, bundled_version.as_deref());
    ServerUpdaterState {
        disabled_reason: check_blockers(state).map_err(DisabledReason::from).err(),
        recovery_required: state.is_server_recovery_required(),
        journal,
        current: CurrentServerInfo {
            target_kind: match bound.active_server.target {
                ServerTarget::Managed { .. } => "managed".to_string(),
                ServerTarget::Remote { .. } => "remote".to_string(),
                ServerTarget::Invalid { .. } => "invalid".to_string(),
                ServerTarget::InvalidBinary { .. } => "invalidBinary".to_string(),
            },
            version,
            version_source,
            binary_origin: binary_origin(
                &bound.paths.memos_bin,
                bound.memos.binary_path.as_deref(),
                &bound.paths.memospot_data,
            ),
            broken_override: paths.active_binary.exists()
                && !is_executable_file(&paths.active_binary),
            binary_path_set: binary_path_is_set(state),
            demo_mode: bound.memos.demo == Some(true)
                || bound.memos.mode.as_deref() == Some("demo"),
            bundled_version,
            bundled_relation,
        },
        preferences: preferences_of(&state.config.snapshot().current),
        latest_backup,
        // Include kind-less terminal states (thread-spawn
        // failure): the poll path must surface them like events do.
        active_operation: (session.phase != OperationPhase::Idle || session.kind.is_some())
            .then_some(session),
    }
}

/// Emit state snapshots to the updater window until the session
/// reaches a terminal phase. Replays on revision change; a
/// bounded wait guarantees the terminal snapshot is delivered
/// even if a notification raced registration.
async fn watch_session<R: Runtime>(
    app: AppHandle<R>,
    session: ServerUpdaterSession,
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
                Window::ServerUpdater.as_str(),
                "server-updater-state",
                &snapshot,
            );
        }
        // Finish only on a terminal state belonging to an
        // operation begun after this watcher spawned (operation
        // identity, not revision ordering): a previous
        // operation's terminal snapshot or a spawn-failure
        // record can never end the watcher early.
        if snapshot.phase.is_terminal() && snapshot.operation_id > captured_operation_id {
            break;
        }
    }
}

/// Claim the operation lock synchronously (busy is an immediate
/// typed rejection) and move the guard into the spawned
/// operation thread, whose enlarged stack carries the funnel's
/// nested poll chain.
fn spawn_operation<R: Runtime + 'static, Fut>(
    app: AppHandle<R>,
    state: AppState,
    guard: tokio::sync::OwnedMutexGuard<()>,
    operation: impl FnOnce(AppHandle<R>, AppState, OperationPorts<R>) -> Fut + Send + 'static,
) where
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let session = state.server_updater.clone();
    let spawn_failure_session = session.clone();
    // Operation identity sampled synchronously before the
    // watcher spawns; every `begin()` increments it, so the
    // watcher can only ever finish on its own operation.
    let captured_operation_id = session.snapshot().operation_id;
    let watcher =
        std::sync::Arc::new(std::sync::Mutex::new(Some(tauri::async_runtime::spawn(
            watch_session(app.clone(), session.clone(), captured_operation_id),
        ))));
    let watcher_in_thread = watcher.clone();
    let spawned = std::thread::Builder::new()
        .name("server-updater-operation".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            // The guard lives at thread scope: every session
            // mutation this thread makes (including the panic
            // path below) happens while the lock is held.
            let _guard = guard;
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tauri::async_runtime::block_on(async move {
                    let ports = OperationPorts {
                        github: std::sync::Arc::new(ProductionGitHub::new()),
                        whole: WholeServerPorts {
                            ready: std::sync::Arc::new(ProductionBudgetedReady),
                            probe_port: std::sync::Arc::new(portpicker::find_free_port),
                            is_debug: cfg!(debug_assertions),
                        },
                    };
                    operation(app, state, ports).await;
                });
            }));
            if caught.is_err() {
                // No operation identity will ever terminate this
                // watcher; stop it instead of leaking the poll.
                if let Some(handle) = watcher_in_thread
                    .lock()
                    .expect("watcher handle lock poisoned")
                    .take()
                {
                    handle.abort();
                }
                session.fail("the server updater operation failed internally");
            }
        });
    if let Err(error) = spawned {
        // No operation will ever begin for this watcher to
        // terminate on; stop it instead of leaking the poll.
        if let Some(handle) = watcher.lock().expect("watcher handle lock poisoned").take() {
            handle.abort();
        }
        spawn_failure_session.fail(format!(
            "could not start the server updater operation: {error}"
        ));
    }
}

fn try_claim(state: &AppState) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
    state
        .server_operation_lock
        .clone()
        .try_lock_owned()
        .map_err(|_| "another Memos server operation is already in progress".to_string())
}

#[tauri::command]
pub async fn get_server_updater_state<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<ServerUpdaterState, String> {
    require_updater_window(&webview)?;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    Ok(build_state(&state, &paths).await)
}

#[tauri::command]
pub async fn list_server_updater_releases<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    source: String,
    page: u32,
) -> Result<ReleaseListPage, String> {
    require_updater_window(&webview)?;
    let source = parse_source(&source).map_err(|error| error.to_string())?;
    let github = ProductionGitHub::new();
    let releases: Vec<ReleaseInfo> =
        super::github::GitHubPort::list_releases(&github, &source, page)
            .await
            .map_err(|error| error.to_string())?;
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let (current, _) = current_version(&state, &paths).await;
    let current = current.unwrap_or_default();
    Ok(ReleaseListPage {
        releases: releases
            .iter()
            .map(|release| ReleaseListEntry {
                relation: version_relation(&current, &release.tag),
                tag: release.tag.clone(),
                published_at: release.published_at.clone(),
                prerelease: release.prerelease,
            })
            .collect(),
        page: page.max(1),
    })
}

#[tauri::command]
pub async fn resolve_server_updater_asset<R: Runtime>(
    webview: Webview<R>,
    source: String,
    tag: String,
    glob_override: Option<String>,
) -> Result<ResolveAssetResult, String> {
    require_updater_window(&webview)?;
    let source = parse_source(&source).map_err(|error| error.to_string())?;
    let (platform, arch) =
        super::release::host_platform_arch().map_err(|error| error.to_string())?;
    let github = ProductionGitHub::new();
    let release = super::github::GitHubPort::fetch_release(&github, &source, &tag)
        .await
        .map_err(|error| error.to_string())?;
    let resolution = resolve_assets(
        &source,
        platform,
        arch,
        &release.assets,
        glob_override.as_deref(),
    );
    Ok(ResolveAssetResult {
        pattern_used: resolution.pattern_used,
        matches: resolution.matches,
        available_assets: release.assets,
    })
}

#[tauri::command]
// Why: the Tauri/IPC-injected parameters plus the frontend payload
// cannot be bundled without changing the command contract.
#[allow(clippy::too_many_arguments)]
pub async fn start_server_updater_install<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    source: String,
    tag: String,
    asset_name: String,
    asset_size: u64,
    glob_override: Option<String>,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    let source = parse_source(&source).map_err(|error| error.to_string())?;
    let guard = try_claim(&state)?;
    let request = InstallRequest {
        source,
        tag,
        asset_name,
        asset_size,
        glob_override,
    };
    spawn_operation(app, (*state).clone(), guard, move |app, state, ports| {
        let session = state.server_updater.clone();
        async move {
            run_install(&app, &state, &session, &ports, request).await;
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn adopt_bundled_server<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    expected_current_version: Option<String>,
    expected_bundled_version: Option<String>,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    let guard = try_claim(&state)?;
    let request = AdoptRequest {
        expected_current_version,
        expected_bundled_version,
    };
    spawn_operation(app, (*state).clone(), guard, move |app, state, ports| {
        let session = state.server_updater.clone();
        async move {
            run_adopt(&app, &state, &session, &ports, request).await;
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn confirm_server_updater_unverified<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    state.server_updater.confirm();
    Ok(())
}

#[tauri::command]
pub async fn cancel_server_updater_install<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    state.server_updater.signal_cancel();
    Ok(())
}

#[tauri::command]
pub async fn rollback_server_updater<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
    backup_id: String,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    let guard = try_claim(&state)?;
    spawn_operation(app, (*state).clone(), guard, move |app, state, ports| {
        let session = state.server_updater.clone();
        async move {
            run_manual_rollback(&app, &state, &session, &ports, &backup_id).await;
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn recover_server_updater<R: Runtime>(
    webview: Webview<R>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_updater_window(&webview)?;
    let guard = try_claim(&state)?;
    spawn_operation(app, (*state).clone(), guard, |app, state, ports| {
        let session = state.server_updater.clone();
        async move {
            run_recover(&app, &state, &session, &ports).await;
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn set_server_updater_source<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    source: String,
) -> Result<ServerUpdaterPreferences, String> {
    require_updater_window(&webview)?;
    let parsed = parse_source(&source).map_err(|error| error.to_string())?;
    let slug = parsed.slug();
    state
        .config
        .update_and_persist(|config| {
            config.memospot.server_updater.source = Some(slug.clone());
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok(preferences_of(&state.config.snapshot().current))
}

#[tauri::command]
pub async fn set_server_updater_glob<R: Runtime>(
    webview: Webview<R>,
    state: State<'_, AppState>,
    source: String,
    glob: Option<String>,
) -> Result<ServerUpdaterPreferences, String> {
    require_updater_window(&webview)?;
    let parsed = parse_source(&source).map_err(|error| error.to_string())?;
    let slug = parsed.slug();
    let trimmed = glob
        .map(|value| value.trim().to_string())
        .filter(|v| !v.is_empty());
    state
        .config
        .update_and_persist(|config| {
            if let Some(glob) = &trimmed {
                config
                    .memospot
                    .server_updater
                    .globs
                    .insert(slug.clone(), glob.clone());
            } else {
                config.memospot.server_updater.globs.remove(&slug);
            }
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok(preferences_of(&state.config.snapshot().current))
}
