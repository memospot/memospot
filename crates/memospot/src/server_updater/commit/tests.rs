use super::*;
use crate::managed_server::test_support::harness;
use crate::remote::ServerTarget;
use crate::runtime_config::ConfigStore;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, linux_release, mock_app, test_ports,
};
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

#[test]
fn blockers_name_each_refusal_independently() {
    // GIVEN a managed, unblocked state
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);

    // WHEN no blocker applies THEN checks pass
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        Config::default(),
    );
    assert_eq!(check_blockers(&state), Ok(()));

    // AND an explicit binary_path (even padded) blocks first
    let mut binary_config = Config::default();
    binary_config.memos.binary_path = Some("  /opt/memos  ".to_string());
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        binary_config,
    );
    assert_eq!(check_blockers(&state), Err(Blocker::BinaryPathSet));

    // AND a blank binary_path is not a blocker
    let mut blank_config = Config::default();
    blank_config.memos.binary_path = Some("   ".to_string());
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        blank_config,
    );
    assert_eq!(check_blockers(&state), Ok(()));

    // AND a saved remote configuration blocks even while the bound
    // runtime is still the managed startup snapshot (the saved
    // switch has not been applied by an app restart)
    let mut remote_config = Config::default();
    remote_config.memospot.remote.enabled = Some(true);
    remote_config.memospot.remote.url = Some("https://example.com/".into());
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        remote_config,
    );
    assert_eq!(check_blockers(&state), Err(Blocker::RemoteTarget));

    // AND a remote BOUND target with a saved local configuration
    // does not block: the commit legs re-resolve from the saved
    // local config, so the swap lands managed
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com/".into(),
        },
        Config::default(),
    );
    assert_eq!(check_blockers(&state), Ok(()));

    // AND the recovery-required flag blocks last
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        Config::default(),
    );
    state.set_server_recovery_required(true);
    assert_eq!(check_blockers(&state), Err(Blocker::RecoveryRequired));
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
    let github = Arc::new(FakeGitHub::new(
        linux_release("26.12.0", "x", 0),
        Vec::new(),
    ));
    let ready = Arc::new(FakeBudgetedReady::new(vec![]));
    let probe = Arc::new(|_| Some(5230));
    let ports = test_ports(github, ready, probe);

    // WHEN the old snapshot is "restarted" THEN it succeeds as a
    // no-op (nothing local was stopped) and spawns nothing
    let reported = restart_old_snapshot(
        app.handle(),
        &state,
        &state.server_updater,
        &ports,
        &config,
        None,
    )
    .await
    .expect("non-managed restart is a no-op success");
    assert_eq!(reported, "");
    assert!(harness_.state.journal().is_empty());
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
