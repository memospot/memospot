//! Bundled-adopt orchestrator: prove the preconditions, then
//! hand the shared commit funnel an `Adopt` mutation (remove
//! the override tree so resolution falls through to the bundled
//! binary). Everything safety-shaped — paired backup, journal,
//! database-drift gate, blocker rechecks, cancel boundaries,
//! rollback — is owned by the funnel, exactly as for install.

#[cfg(test)]
mod tests;

use super::commit::{OperationPorts, bound_override_executable, check_blockers, fail_session};
use super::install::{AdoptTarget, CommitMutation, commit_mutation};
use super::journal::{hash_binary_sync, updater_paths};
use super::release::{VersionRelation, bundled_relation, normalize_version};
use super::session::{OperationKind, ServerUpdaterSession};
use crate::runtime_config::AppState;
use crate::startup::find_bundled_memos;
use crate::user_path::is_executable_file;
use crate::whole_server::current_version;
use config::Config;

/// One adopt request from the updater screen. The expected
/// versions are the ones the user confirmed; the backend
/// rechecks them under the operation lock and refuses when the
/// state moved since the confirmation, so a stale screen can
/// never bypass the downgrade-class confirmations.
pub(crate) struct AdoptRequest {
    pub expected_current_version: Option<String>,
    pub expected_bundled_version: Option<String>,
}

/// Run one adopt under the caller's already-claimed operation
/// lock guard. Terminal state is always recorded on the session.
pub(crate) async fn run_adopt<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    request: AdoptRequest,
) {
    let bundled_version = crate::startup::BUNDLED_MEMOS_VERSION.map(str::to_string);
    run_adopt_with_bundled(app, state, session, ports, request, bundled_version).await
}

async fn run_adopt_with_bundled<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    request: AdoptRequest,
    bundled_version: Option<String>,
) {
    if let Err(error) = session.begin(OperationKind::Adopt) {
        session.fail(error);
        return;
    }
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let adopt_start_config: Config = (*state.config.snapshot().current).clone();
    let adopt_start_runtime = state.runtime_snapshot();
    let baseline_config: Config = (*state.config.restart_baseline_snapshot()).clone();

    if let Err(blocker) = check_blockers(state) {
        fail_session(session, blocker.to_string());
        return;
    }
    if !bound_override_executable(state, &paths) {
        fail_session(
            session,
            "adopt requires the installed override as the bound server; \
             the bound server is not an executable installed override",
        );
        return;
    }

    // Both versions must be known and parsable: with either side
    // unknown the health gate degrades to presence-only and adopt
    // could silently replace a known-good override with an older
    // or incompatible binary. Unknown means unknown, including a
    // present-but-unparsable tag on either side.
    let (current_version, _) = current_version(state, &paths).await;
    let (Some(current), Some(bundled)) = (&current_version, &bundled_version) else {
        fail_session(
            session,
            "cannot adopt the bundled server because the current or \
             bundled Memos version is unknown",
        );
        return;
    };
    if bundled_relation(Some(current), Some(bundled)) == VersionRelation::Unknown {
        fail_session(
            session,
            "cannot adopt the bundled server because the current or \
             bundled Memos version is unknown",
        );
        return;
    }
    if request.expected_current_version.as_ref() != Some(current)
        || request.expected_bundled_version.as_ref() != Some(bundled)
    {
        fail_session(
            session,
            "the current or bundled version changed since you reviewed it; \
             review the versions again before adopting",
        );
        return;
    }

    // Bundled-candidate preflight, before anything stops: the
    // bundled tier must resolve to an executable file whose hash
    // the journal can record. Resolution failure here is a plain
    // refusal; mid-commit it would strand the user in rollback.
    let candidate = match find_bundled_memos(
        &adopt_start_runtime.paths.memospot_data,
        &adopt_start_runtime.paths.memospot_cwd,
    ) {
        Ok(candidate) => candidate,
        Err(detail) => {
            fail_session(
                session,
                format!(
                    "the bundled Memos binary could not be found ({detail}); \
                     nothing was changed"
                ),
            );
            return;
        }
    };
    if !is_executable_file(&candidate) {
        fail_session(
            session,
            format!(
                "the bundled Memos binary at {} is not executable; nothing was changed",
                candidate.display()
            ),
        );
        return;
    }
    let bundled_sha256 = match hash_binary_sync(&candidate) {
        Ok(Some(hash)) => hash,
        _ => {
            fail_session(
                session,
                "the bundled Memos binary could not be verified before \
                 adopting; nothing was changed",
            );
            return;
        }
    };

    // Bundled binaries in the known non-embedded range need a
    // dist folder in their working directory, and the readiness
    // gate cannot see a missing frontend. Refuse before stop
    // when no dist would resolve for the bundled runtime.
    if bundled_needs_dist(bundled, &adopt_start_runtime, &candidate) {
        fail_session(
            session,
            format!(
                "bundled Memos {bundled} needs a frontend dist folder and \
                 none resolves for the bundled server; nothing was changed"
            ),
        );
        return;
    }

    let target = AdoptTarget {
        bundled_path: candidate,
        bundled_tag: bundled.clone(),
        bundled_sha256,
        expected_current_version: current_version.clone(),
    };
    let _ = Box::pin(commit_mutation(
        app,
        state,
        session,
        ports,
        CommitMutation::Adopt { target: &target },
        &adopt_start_config,
        &adopt_start_runtime,
        &baseline_config,
    ))
    .await;
}

/// Whether adopting `bundled_tag` would strand the server
/// without a frontend: the tag is in the known non-embedded
/// range and no dist resolves for the hypothetical bundled
/// runtime (the bound snapshot with its binary path swapped for
/// the bundled candidate, so origin-aware dist pairing prices
/// the bundled tier, not the override).
fn bundled_needs_dist(
    bundled_tag: &str,
    runtime: &crate::runtime_config::RuntimeContext,
    candidate: &std::path::Path,
) -> bool {
    if !bundled_tag_needs_dist(bundled_tag) {
        return false;
    }
    let mut hypothetical = runtime.clone();
    hypothetical.paths.memos_bin = candidate.to_path_buf();
    crate::managed_server::effective_dist_dir(&hypothetical).is_none()
}

/// Whether `bundled_tag` is in the known range whose binaries
/// cannot serve their frontend without a dist folder in the
/// working directory. Shared by the adopt preflight (hypothetical
/// runtime) and the funnel's rebound-runtime recheck.
pub(crate) fn bundled_tag_needs_dist(bundled_tag: &str) -> bool {
    normalize_version(bundled_tag).is_some_and(|version| {
        version >= crate::managed_server::NON_EMBEDDED_DIST_FIRST
            && version <= crate::managed_server::NON_EMBEDDED_DIST_LAST
    })
}
