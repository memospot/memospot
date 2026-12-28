//! Updater-owned commit pieces: the pre-swap blockers, the
//! GitHub-carrying port bundle, terminal session writes, and
//! the post-journal rollback funnel wrapper. The shared
//! whole-server legs themselves live in `crate::whole_server`;
//! the swap legs (staged install, bundled-adopt removal) stay
//! here because they belong to the updater-owned commit funnel.

#[cfg(test)]
mod tests;

mod swap;

use super::github::GitHubPort;
use super::journal::Journal;
use super::session::ServerUpdaterSession;
use crate::paired_backup::paired_backup_dir;
use crate::runtime_config::AppState;
use crate::whole_server::WholeServerPorts;
use config::Config;
pub(crate) use swap::{remove_override_tree, swap_staged};

/// Host seams an updater operation owns: the GitHub system
/// seam plus the shared whole-server ports.
pub(crate) struct OperationPorts<R: tauri::Runtime> {
    pub github: std::sync::Arc<dyn GitHubPort>,
    pub whole: WholeServerPorts<R>,
}

/// Why a whole-server swap is refused before anything stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Blocker {
    BinaryPathSet,
    RemoteTarget,
    RecoveryRequired,
}

impl std::fmt::Display for Blocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BinaryPathSet => write!(
                f,
                "a custom Memos binary path is configured; clear it in Settings to use the built-in updater"
            ),
            Self::RemoteTarget => write!(
                f,
                "a remote Memos server is configured; the local server cannot be updated"
            ),
            Self::RecoveryRequired => {
                write!(f, "Memos server recovery is required before this operation")
            }
        }
    }
}

/// Whether the currently bound binary is the executable
/// server-updater override. Adopt's precondition: without it, a
/// bundled-origin adopt would back up the bundled binary and any
/// rollback would materialize that copy into the override tree,
/// shadowing every future bundled update.
pub(crate) fn bound_override_executable(
    state: &AppState,
    paths: &super::journal::UpdaterPaths,
) -> bool {
    let bound = state.runtime_snapshot();
    crate::startup::binary_origin(
        &bound.paths.memos_bin,
        bound.memos.binary_path.as_deref(),
        &bound.paths.memospot_data,
    ) == crate::paired_backup::BinaryOrigin::Override
        && crate::user_path::is_executable_file(&paths.active_binary)
}

/// Whole-swap blockers against the current configuration and the
/// bound snapshot. Pure check: safe to re-run at every boundary.
///
/// The remote-target check reads the SAVED configuration's local
/// intent, not the bound runtime target: a remote switch saved
/// without an app restart leaves the bound snapshot managed, and
/// the commit legs (which re-resolve from the saved config) would
/// otherwise stop the server before discovering the flip.
pub(crate) fn check_blockers(state: &AppState) -> Result<(), Blocker> {
    if crate::whole_server::binary_path_is_set(state) {
        return Err(Blocker::BinaryPathSet);
    }
    let current = state.config.snapshot().current;
    if !crate::runtime_config::store::is_local_intended(&current) {
        return Err(Blocker::RemoteTarget);
    }
    if state.is_server_recovery_required() {
        return Err(Blocker::RecoveryRequired);
    }
    Ok(())
}

/// Record a terminal failure on the session with its log line.
pub(crate) fn fail_session(session: &ServerUpdaterSession, error: impl Into<String>) {
    let error = error.into();
    session.log(error.clone());
    session.fail(error);
}

/// Record a terminal critical state. A retained journal also
/// raises the recovery-required flag so hot restart/apply stay
/// refused and the recovery retry is the way forward.
pub(crate) fn critical_session(
    state: &AppState,
    session: &ServerUpdaterSession,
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

/// Post-journal commit failure funnel: restore the paired
/// backup and report the rolled-back state, or land critical
/// with the journal retained for the recovery retry.
pub(crate) async fn rollback_funnel<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    journal: Option<Journal>,
    install_start_config: &Config,
    detail: String,
) {
    let Some(journal) = journal else {
        fail_session(session, detail);
        return;
    };
    let context = crate::whole_server::RollbackContext {
        backup_dir: paired_backup_dir(&journal.backups_dir, &journal.backup_id),
        journal,
        install_start_config: install_start_config.clone(),
    };
    match Box::pin(crate::whole_server::rollback_to_pair(
        app,
        state,
        session,
        &ports.whole,
        &context,
    ))
    .await
    {
        Ok(manifest) => {
            session.log(format!(
                "rolled back to {}",
                manifest
                    .from_version
                    .as_deref()
                    .unwrap_or("previous version")
            ));
            session.rolled_back(
                format!(
                    "{detail}; the previous Memos server and database \
                     were restored. Data written after the pre-update \
                     backup was taken has been lost."
                ),
                manifest.from_version,
            );
        }
        Err(critical_detail) => critical_session(state, session, critical_detail, true),
    }
}
