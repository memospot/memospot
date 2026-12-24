use super::*;
use crate::managed_server::test_support::harness;
use crate::remote::ServerTarget;
use crate::runtime_config::ConfigStore;
use crate::server_updater::journal::updater_paths;
use crate::server_updater::test_support::{FakeBudgetedReady, mock_app};
use config::Config;
use std::sync::Arc;
use tempfile::TempDir;

fn state_with(
    dir: &TempDir,
    harness_: &crate::managed_server::test_support::Harness,
    target: ServerTarget,
    config: Config,
) -> AppState {
    let store = ConfigStore::new(
        config.clone(),
        config.clone(),
        dir.path().join("memospot.yaml"),
    );
    let server = crate::managed_server::test_support::bound(
        dir,
        harness_,
        target,
        config.memos.clone(),
        false,
    );
    AppState::new(server, store)
}

fn test_whole_ports(
    ready_results: Vec<Result<String, crate::readiness::ReadyError>>,
) -> WholeServerPorts<tauri::test::MockRuntime> {
    WholeServerPorts {
        ready: Arc::new(FakeBudgetedReady::new(ready_results)),
        probe_port: Arc::new(|_| Some(5230)),
        is_debug: false,
    }
}

#[tokio::test]
async fn restart_old_snapshot_is_a_noop_for_a_remote_bound_target() {
    // GIVEN a bound remote runtime with a saved local config
    // (the state where pre-swap aborts must not escalate)
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let config = Config::default();
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com/".into(),
        },
        config.clone(),
    );
    let app = mock_app(state.clone());
    let ports = test_whole_ports(vec![]);

    // WHEN the old snapshot is "restarted" THEN it succeeds as a
    // no-op (nothing local was stopped) and spawns nothing
    let reported = restart_old_snapshot(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        &config,
        None,
        true,
    )
    .await
    .expect("non-managed restart is a no-op success");
    assert_eq!(reported, "");
    assert_eq!(harness_.state.journal_count("spawn"), 0);
    assert_eq!(harness_.state.journal_count("kill_children"), 0);
}

#[tokio::test]
async fn restart_old_snapshot_skips_a_server_that_was_not_running() {
    // GIVEN a bound managed runtime whose server was stopped
    // (verified-not-running evidence) before the abort
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let config = Config::default();
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        config.clone(),
    );
    let app = mock_app(state.clone());
    let ports = test_whole_ports(vec![]);

    // WHEN the old snapshot restart runs with was_running false
    // THEN it is a no-op success and spawns nothing
    let reported = restart_old_snapshot(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        &config,
        None,
        false,
    )
    .await
    .expect("not-running restart is a no-op success");
    assert_eq!(reported, "");
    assert_eq!(harness_.state.journal_count("spawn"), 0);
}

#[tokio::test]
async fn current_version_trusts_the_runtime_only_for_a_managed_bound_target() {
    // GIVEN a runtime-reported version over a managed bound
    // target, and no override record on disk
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let managed = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        Config::default(),
    );
    managed.server_status.record_version("26.11.3".to_string());
    let paths = updater_paths(&managed.runtime_snapshot().paths.memospot_data);

    // WHEN the current version is read THEN the runtime report
    // is the local version
    assert_eq!(
        current_version(&managed, &paths).await,
        (Some("26.11.3".to_string()), VersionSource::Runtime)
    );

    // AND with the same runtime report over a remote bound
    // target (a remote→local saved switch not yet applied) the
    // report belongs to the remote server and must not label
    // local state: fall back to the override record, here absent
    let remote = state_with(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com/".into(),
        },
        Config::default(),
    );
    remote.server_status.record_version("26.11.3".to_string());
    assert_eq!(
        current_version(&remote, &paths).await,
        (None, VersionSource::Unknown)
    );
}
