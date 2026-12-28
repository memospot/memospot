use super::*;
use crate::managed_server::test_support::harness;
use crate::remote::ServerTarget;
use crate::runtime_config::ConfigStore;
use crate::server_updater::journal::{
    ActiveOrigin, ActiveRecord, updater_paths, write_active_record,
};
use crate::server_updater::test_support::{FakeBudgetedReady, make_executable, mock_app};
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
    let server =
        crate::managed_server::test_support::bound(dir, harness_, target, config.memos, false);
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

#[tokio::test]
async fn current_version_reads_the_override_record_only_for_an_override_bound_binary() {
    // GIVEN a stale override record (26.9.9) on disk, no runtime
    // version, and a bound binary that is not the override
    let dir = TempDir::new().expect("tempdir");
    let harness_ = harness(&dir);
    let state = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        Config::default(),
    );
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"stale override").expect("override binary");
    make_executable(&paths.active_binary);
    write_active_record(
        &paths,
        &ActiveRecord {
            tag: "26.9.9".to_string(),
            source_repo: "memospot/memos-builds".to_string(),
            asset_name: "memos-26.9.9-linux-x86_64.tar.gz".to_string(),
            binary_sha256: "a".repeat(64),
            installed_at: "2026-12-01T00:00:00Z".to_string(),
            origin: ActiveOrigin::Install,
        },
    )
    .await
    .expect("active record");

    // WHEN the current version is read under the non-override
    // bound binary THEN the stale record must not lend its tag
    // to this tier: the bound version is unknown
    assert_eq!(
        current_version(&state, &paths).await,
        (None, VersionSource::Unknown)
    );

    // AND once the bound binary actually is the override, the
    // same record is the bound version's own record
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = paths.active_binary.clone();
    state.rebind_runtime(runtime);
    assert_eq!(
        current_version(&state, &paths).await,
        (Some("26.9.9".to_string()), VersionSource::OverrideRecord)
    );

    // AND when that override binary is not executable (the
    // recovery-required fallback snapshot binds its path
    // unconditionally), the record must not surface either: a
    // dead override's tag is not a bound version
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&paths.active_binary, std::fs::Permissions::from_mode(0o644))
            .expect("strip executable");
        assert_eq!(
            current_version(&state, &paths).await,
            (None, VersionSource::Unknown)
        );
        make_executable(&paths.active_binary);
    }

    // AND with an explicit binary path configured the record is
    // again not the bound binary's, whatever path equality the
    // snapshot carries
    let mut explicit_config = Config::default();
    explicit_config.memos.binary_path = Some(
        state
            .runtime_snapshot()
            .paths
            .memos_bin
            .to_string_lossy()
            .into_owned(),
    );
    let explicit = state_with(
        &dir,
        &harness_,
        ServerTarget::Managed {
            url: "http://localhost:5230/".into(),
        },
        explicit_config,
    );
    assert_eq!(
        current_version(&explicit, &paths).await,
        (None, VersionSource::Unknown)
    );

    // AND a remote-bound snapshot whose resolved binary is the
    // override still must not present the record as the bound
    // version: the bound target is not the local server at all
    let remote_bound = state_with(
        &dir,
        &harness_,
        ServerTarget::Remote {
            url: "https://example.com/".into(),
        },
        Config::default(),
    );
    let mut runtime = remote_bound.runtime_snapshot();
    runtime.paths.memos_bin = paths.active_binary.clone();
    remote_bound.rebind_runtime(runtime);
    assert_eq!(
        current_version(&remote_bound, &paths).await,
        (None, VersionSource::Unknown)
    );
}
