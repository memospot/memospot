//! Rebind + start legs for swap operations: probe the port,
//! re-resolve the runtime wholesale from a config snapshot,
//! then start it and pass the budgeted readiness gate.

use crate::runtime_config::{AppState, RuntimeContext};
use crate::server_restart::{effective_snapshot, target_not_managed_error};
use crate::startup::{purge_demo_databases, resolve_runtime};
use config::Config;

use super::{OperationPorts, READY_BUDGET, runtime_url};
use crate::server_updater::session::{OperationPhase, ServerUpdaterSession};

/// Probe the port and re-resolve from a config snapshot (now
/// picking up the current binary tier) without rebinding. The
/// recovery retry inspects the resolved target before deciding
/// whether a start leg applies.
pub(crate) async fn resolve_bound_runtime<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    ports: &OperationPorts<R>,
    config_snapshot: &Config,
) -> Result<RuntimeContext, String> {
    let bound = state.runtime_snapshot();
    let effective = effective_snapshot(config_snapshot, ports.is_debug);
    let preferred_port = effective.memos.port.unwrap_or_default();
    let probed_port = (*ports.probe_port)(preferred_port)
        .ok_or_else(|| "no free port available for the Memos server".to_string())?;

    let mut final_snapshot = effective;
    final_snapshot.memos.port = Some(probed_port);
    let app_version = app.package_info().version.to_string();
    resolve_runtime(
        &final_snapshot,
        &bound.paths.memospot_data,
        &bound.paths.memospot_cwd,
        &app_version,
        ports.is_debug,
    )
    .map_err(|error| error.to_string())
}

/// Persist a probed port conditionally (debug builds never
/// persist runtime ports into configuration state).
pub(crate) async fn persist_probed_port(
    state: &AppState,
    ports_is_debug: bool,
    config_snapshot: &Config,
    probed_port: u16,
) {
    if !ports_is_debug {
        state
            .config
            .replace_current_port_if_unchanged(config_snapshot.memos.port, probed_port)
            .await;
    }
}

/// Resolve, flip-check, conditionally persist, and rebind
/// wholesale. Mirrors `server_restart`'s apply leg.
pub(crate) async fn probe_and_rebind<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    ports: &OperationPorts<R>,
    install_start_config: &Config,
) -> Result<RuntimeContext, String> {
    let final_runtime = resolve_bound_runtime(app, state, ports, install_start_config).await?;
    if !final_runtime.active_server.target.is_managed() {
        return Err(format!(
            "probing port {} would switch the server target; \
             operation aborted ({})",
            final_runtime.memos.port.unwrap_or_default(),
            target_not_managed_error(&final_runtime.active_server.target)
        ));
    }
    if let Some(probed_port) = final_runtime.memos.port {
        persist_probed_port(state, ports.is_debug, install_start_config, probed_port).await;
    }
    state.rebind_runtime(final_runtime.clone());
    Ok(final_runtime)
}

/// Purge (when required), start the bound runtime with the
/// baseline config, and pass the budgeted gate.
pub(crate) async fn start_and_gate<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
    session: &ServerUpdaterSession,
    ports: &OperationPorts<R>,
    runtime: &RuntimeContext,
    baseline_config: &Config,
    expected_tag: Option<&str>,
    purge_required: bool,
    phases: (OperationPhase, OperationPhase),
) -> Result<String, String> {
    if purge_required {
        purge_demo_databases(&runtime.memos, &runtime.paths.memos_data)
            .map_err(|error| format!("failed to remove demo database: {error}"))?;
    } else if let Err(error) = purge_demo_databases(&runtime.memos, &runtime.paths.memos_data) {
        session.log(format!("demo database purge before start: {error}"));
    }
    session.set_phase(phases.0);
    state
        .managed_memos_server
        .start(baseline_config)
        .await
        .map_err(|error| error.to_string())?;
    state.server_status.clear_spawn_failure();
    let url = runtime_url(runtime)?;
    session.set_phase(phases.1);
    ports
        .ready
        .await_ready_budgeted(
            app,
            &state.server_status,
            &url,
            expected_tag,
            READY_BUDGET,
            !state.is_shutting_down(),
            &state.shutting_down,
        )
        .await
        .map_err(|error| error.to_string())
}
