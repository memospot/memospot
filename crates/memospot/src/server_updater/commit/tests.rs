use super::*;
use crate::managed_server::test_support::harness;
use crate::remote::ServerTarget;
use crate::runtime_config::ConfigStore;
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
