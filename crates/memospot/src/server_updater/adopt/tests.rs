use super::*;
use crate::paired_backup::{list_paired_backups, read_paired_manifest};
use crate::readiness::ReadyError;
use crate::server_updater::github::AssetInfo;
use crate::server_updater::github::ReleaseInfo;
use crate::server_updater::journal::{
    ActiveOrigin, ActiveRecord, JournalRead, binary_file_name, read_active_record,
    read_journal, write_active_record,
};
use crate::server_updater::session::OperationPhase;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, db_path_of, fixed_probe, make_executable, mock_app,
    test_ports, updater_state, write_database,
};
use crate::whole_server::backups_dir_for;
use std::sync::Arc;
use tempfile::TempDir;

const CURRENT: &str = "26.11.3";
const BUNDLED: &str = "26.12.0";
const OVERRIDE_BINARY: &[u8] = b"fake-override";
const BUNDLED_BINARY: &[u8] = b"bundled-binary";

struct Fixture {
    state: AppState,
    ready: Arc<FakeBudgetedReady>,
    app: tauri::App<tauri::test::MockRuntime>,
    candidate: std::path::PathBuf,
    bound_bin: std::path::PathBuf,
    bundled: Option<String>,
}

async fn fixture(dir: &TempDir, ready_results: Vec<Result<String, ReadyError>>) -> Fixture {
    let (state, _harness_) = updater_state(dir, false);
    let data_dir = state.runtime_snapshot().paths.memospot_data.clone();
    let paths = updater_paths(&data_dir);

    // The override tier as a previous install left it: executable
    // binary, dist tree, and the active record naming CURRENT.
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, OVERRIDE_BINARY).expect("override binary");
    make_executable(&paths.active_binary);
    std::fs::create_dir_all(&paths.active_dist).expect("override dist");
    std::fs::write(paths.active_dist.join("index.html"), b"override-ui")
        .expect("override dist");
    write_active_record(
        &paths,
        &ActiveRecord {
            tag: CURRENT.to_string(),
            source_repo: "memospot/memos-builds".to_string(),
            asset_name: "memos-26.11.3-linux-x86_64.tar.gz".to_string(),
            binary_sha256: "a".repeat(64),
            installed_at: "2026-12-01T00:00:00Z".to_string(),
            origin: ActiveOrigin::Install,
        },
    )
    .await
    .expect("active record");

    // The bundled candidate where the bundled search looks first
    // in tests: the Memospot cwd.
    let cwd = state.runtime_snapshot().paths.memospot_cwd.clone();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let candidate = cwd.join(binary_file_name());
    std::fs::write(&candidate, BUNDLED_BINARY).expect("bundled candidate");
    make_executable(&candidate);

    // Bind the snapshot to the override, as startup resolution
    // would leave it with an executable override present.
    let mut runtime = state.runtime_snapshot();
    let bound_bin = runtime.paths.memos_bin.clone();
    runtime.paths.memos_bin = paths.active_binary.clone();
    state.rebind_runtime(runtime);
    state.server_status.record_version(CURRENT.to_string());
    write_database(&db_path_of(&state)).await;

    let app = mock_app(state.clone());
    Fixture {
        state,
        ready: Arc::new(FakeBudgetedReady::new(ready_results)),
        app,
        candidate,
        bound_bin,
        bundled: Some(BUNDLED.to_string()),
    }
}

impl Fixture {
    async fn run(&self, request: AdoptRequest) {
        let release = ReleaseInfo {
            tag: BUNDLED.to_string(),
            published_at: None,
            prerelease: false,
            assets: vec![AssetInfo {
                name: "unused".to_string(),
                size: 0,
                download_url: "https://example.invalid/unused".to_string(),
            }],
        };
        let ports = test_ports(
            Arc::new(FakeGitHub::new(release, Vec::new())),
            self.ready.clone(),
            Arc::new(fixed_probe(5230)),
        );
        run_adopt_with_bundled(
            self.app.handle(),
            &self.state,
            &self.state.server_updater,
            &ports,
            request,
            self.bundled.clone(),
        )
        .await;
    }

    fn session(&self) -> crate::server_updater::session::SessionState {
        self.state.server_updater.snapshot()
    }

    fn request(&self) -> AdoptRequest {
        AdoptRequest {
            expected_current_version: Some(CURRENT.to_string()),
            expected_bundled_version: self.bundled.clone(),
        }
    }

    fn paths(&self) -> super::super::journal::UpdaterPaths {
        updater_paths(&self.state.runtime_snapshot().paths.memospot_data)
    }
}

#[tokio::test]
async fn adopt_removes_the_override_and_serves_the_bundled_server() {
    // GIVEN an executable override bound at CURRENT and a
    // resolvable bundled candidate at BUNDLED reporting ready
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    let paths = fx.paths();

    // WHEN adopt runs THEN it succeeds with the override tree
    // gone (future bundled updates can no longer be shadowed),
    // the journal cleared, the bound binary the bundled
    // candidate, and a paired backup spanning CURRENT -> BUNDLED
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some(BUNDLED));
    assert!(!paths.active_dir.exists());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert_eq!(fx.state.runtime_snapshot().paths.memos_bin, fx.candidate);
    let backups = backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("list backups");
    assert_eq!(listings.len(), 1);
    assert_eq!(listings[0].to_version.as_deref(), Some(BUNDLED));
    assert_eq!(listings[0].from_version.as_deref(), Some(CURRENT));
}

#[tokio::test]
async fn adopt_health_failure_restores_the_override_pair() {
    // GIVEN a bundled candidate whose server never becomes
    // ready, with the restored override reporting CURRENT
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Err(ReadyError::NotReady), Ok(CURRENT.to_string())],
    )
    .await;
    let paths = fx.paths();

    // WHEN adopt runs THEN the funnel restores the previous
    // pair: override binary and active record back in place
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::RolledBack);
    assert_eq!(session.result_version.as_deref(), Some(CURRENT));
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        OVERRIDE_BINARY
    );
    let record = read_active_record(&paths).await.expect("active record");
    assert_eq!(record.tag, CURRENT);
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn adopt_refuses_when_the_bound_binary_is_not_the_override() {
    // GIVEN a bundled-origin bound binary (the fixture binary,
    // not the override path) with an override tree on disk
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    let mut runtime = fx.state.runtime_snapshot();
    runtime.paths.memos_bin = fx.bound_bin.clone();
    fx.state.rebind_runtime(runtime);
    let paths = fx.paths();

    // WHEN adopt runs THEN it refuses before stopping anything:
    // adopting a bundled-origin server could only materialize
    // the bundled copy into the override tree on rollback and
    // shadow every future bundled update
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("installed override"), "{error}");
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("override untouched"),
        OVERRIDE_BINARY
    );
    let backups = backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);
    assert_eq!(
        list_paired_backups(&backups).expect("list backups").len(),
        0
    );
}

#[tokio::test]
async fn adopt_refuses_when_the_bundled_version_is_unknown() {
    // GIVEN a build with no baked bundled version
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    fx.bundled = None;
    let paths = fx.paths();

    // WHEN adopt runs THEN it refuses before any mutation: with
    // the bundled version unknown the health gate cannot tell an
    // upgrade from a downgrade against the migrated database
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("unknown"), "{error}");
    assert!(paths.active_binary.exists());
    assert_eq!(
        fx.state.runtime_snapshot().paths.memos_bin,
        paths.active_binary
    );
}

#[tokio::test]
async fn adopt_refuses_when_the_confirmed_versions_moved() {
    // GIVEN a screen that confirmed against CURRENT while the
    // bound server now reports a different current version
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    let paths = fx.paths();
    let mut request = fx.request();
    request.expected_current_version = Some("26.10.0".to_string());

    // WHEN adopt runs THEN the stale confirmation is refused
    // before anything stops, so the downgrade-class asks the
    // user answered still describe the operation that runs
    fx.run(request).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("changed since you reviewed"), "{error}");
    assert!(paths.active_binary.exists());

    // AND a moved bundled confirmation is refused the same way
    let mut bundled_request = fx.request();
    bundled_request.expected_bundled_version = Some("26.9.0".to_string());
    fx.run(bundled_request).await;
    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("changed since you reviewed"), "{error}");
    assert!(paths.active_binary.exists());
}

#[tokio::test]
async fn adopt_refuses_when_the_bundled_version_does_not_parse() {
    // GIVEN a baked bundled tag that is present but unparsable
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    fx.bundled = Some("nightly".to_string());
    let paths = fx.paths();

    // WHEN adopt runs THEN it refuses like an unknown version:
    // an unparsable tag would degrade the health gate to
    // presence-only and could adopt a downgrade invisibly
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("unknown"), "{error}");
    assert!(paths.active_binary.exists());
}

#[tokio::test]
async fn adopt_succeeds_when_the_bundled_version_equals_the_override() {
    // GIVEN an override already at the bundled version
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![Ok(CURRENT.to_string())]).await;
    fx.bundled = Some(CURRENT.to_string());
    let paths = fx.paths();

    // WHEN adopt runs THEN it lands on the same version with
    // the redundant override tree removed
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some(CURRENT));
    assert!(!paths.active_dir.exists());
}

#[tokio::test]
async fn adopt_refuses_when_no_dist_resolves_for_a_non_embedded_bundled_range() {
    // GIVEN a bundled tag from the known non-embedded range and
    // no dist folder anywhere the bundled tier searches
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![Ok("0.21.0".to_string())]).await;
    fx.bundled = Some("0.21.0".to_string());
    let paths = fx.paths();

    // WHEN adopt runs THEN it refuses before stopping: the
    // readiness gate cannot see a missing frontend, so adopting
    // would strand a healthy API with no UI
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("dist folder"), "{error}");
    assert!(paths.active_binary.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn adopt_refuses_when_the_bundled_candidate_is_not_executable() {
    // GIVEN a bundled candidate that resolves but lost its
    // executable permissions
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fx.candidate, std::fs::Permissions::from_mode(0o644))
            .expect("strip executable");
    }
    let paths = fx.paths();

    // WHEN adopt runs THEN preflight refuses before stopping,
    // with the override still bound and intact
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("not executable"), "{error}");
    assert!(paths.active_binary.exists());
    assert_eq!(
        fx.state.runtime_snapshot().paths.memos_bin,
        paths.active_binary
    );
}

#[tokio::test]
async fn adopt_refuses_while_a_custom_binary_path_is_set() {
    // GIVEN a custom binary path configured in Settings
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.binary_path = Some("/nonexistent/memos".to_string());
        })
        .await
        .expect("persist binary path");
    let paths = fx.paths();

    // WHEN adopt runs THEN the binary-path blocker refuses it
    // with the stated reason and the override stays bound
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.expect("failure reason");
    assert!(error.contains("custom Memos binary path"), "{error}");
    assert!(paths.active_binary.exists());
}

#[tokio::test]
async fn adopt_cancelled_during_the_health_gate_restores_the_override_pair() {
    // GIVEN an adopt whose bundled server reports ready while
    // the user cancels from inside the gate
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string()), Ok(CURRENT.to_string())]).await;
    let session = fx.state.server_updater.clone();
    *fx.ready.on_ready.lock().expect("on_ready lock") =
        Some(Arc::new(move || session.signal_cancel()));
    let paths = fx.paths();

    // WHEN adopt runs THEN the post-removal cancel routes into
    // the rollback funnel: the override pair is restored and
    // serving, because the commit point already passed
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::RolledBack);
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        OVERRIDE_BINARY
    );
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn adopt_succeeds_in_demo_mode_on_the_bundled_binary() {
    // GIVEN demo mode in both the saved configuration (which
    // the funnel rebinds and purges from) and the bound
    // snapshot, with the demo database file written
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(BUNDLED.to_string())]).await;
    fx.state
        .config
        .update_and_persist(|config| {
            config.memos.demo = Some(true);
            config.memos.mode = Some("demo".to_string());
        })
        .await
        .expect("persist demo config");
    let demo_db = fx
        .state
        .runtime_snapshot()
        .paths
        .memospot_data
        .join("memos_demo.db");
    write_database(&demo_db).await;
    let mut runtime = fx.state.runtime_snapshot();
    runtime.memos.demo = Some(true);
    runtime.memos.mode = Some("demo".to_string());
    runtime.paths.memos_db_file = demo_db;
    fx.state.rebind_runtime(runtime);
    let paths = fx.paths();

    // WHEN adopt runs THEN it completes on the bundled binary
    // and the paired backup captures demo mode, so the demo
    // legs (rebind purge, backup mode) really ran; only the
    // confirmation copy differs, and that is the screen's to show
    fx.run(fx.request()).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some(BUNDLED));
    assert!(!paths.active_dir.exists());
    let backups = backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("list backups");
    let manifest = read_paired_manifest(&listings[0].dir)
        .await
        .expect("manifest");
    assert_eq!(manifest.mode, "demo");
}
