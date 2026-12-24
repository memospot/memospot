use super::*;
use crate::paired_backup::{hash_file, list_paired_backups, read_paired_manifest};
use crate::readiness::ReadyError;
use crate::server_updater::github::AssetInfo;
use crate::server_updater::journal::JournalRead;
use crate::server_updater::journal::read_journal;
use crate::server_updater::release::{
    DEFAULT_PRESET, candidate_patterns, host_platform_arch, parse_source,
};
use crate::server_updater::session::OperationPhase;
use crate::server_updater::test_support::{
    FakeBudgetedReady, FakeGitHub, checksum_text, db_path_of, fixed_probe, linux_release,
    make_executable, mock_app, test_ports, updater_state, write_database, zip_bytes,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tempfile::TempDir;

const NEW_BINARY: &[u8] = b"new memos binary";
const TAG: &str = "26.12.0";

/// Host asset for the fixture release: the base (last) preset
/// candidate pattern for this host, instantiated with the tag.
/// The install re-resolves assets against host candidate
/// patterns, so a fixed Linux asset name fails on Windows/macOS.
fn host_asset_name() -> String {
    let (platform, arch) = host_platform_arch().expect("supported test host");
    let source = parse_source(DEFAULT_PRESET).expect("preset");
    let pattern = candidate_patterns(&source, platform, arch)
        .into_iter()
        .last()
        .expect("candidate pattern");
    pattern.replacen('*', TAG, 1)
}

struct Fixture {
    state: AppState,
    harness_: crate::managed_server::test_support::Harness,
    github: FakeGitHub,
    ready: Arc<FakeBudgetedReady>,
    probe: Arc<dyn Fn(u16) -> Option<u16> + Send + Sync>,
    app: tauri::App<tauri::test::MockRuntime>,
    asset_name: String,
}

async fn fixture(
    dir: &TempDir,
    ready_results: Vec<Result<String, ReadyError>>,
    with_checksum: bool,
) -> Fixture {
    let (state, harness_) = updater_state(dir, false);
    make_executable(&state.runtime_snapshot().paths.memos_bin);
    state.server_status.record_version("26.11.3".to_string());
    write_database(&db_path_of(&state)).await;

    // Bundled dist the backup should capture.
    let data_dir = state.runtime_snapshot().paths.memospot_data.clone();
    std::fs::create_dir_all(data_dir.join("dist")).expect("dist dir");
    std::fs::write(data_dir.join("dist").join("index.html"), b"old-ui").expect("dist fixture");

    // Seed the override tier the way a previous install would.
    // Commit-leg resolutions must find a binary without relying
    // on a bundled sidecar existing on this machine (clean CI
    // checkouts have none, and find_memos then fails outright).
    let paths = updater_paths(&data_dir);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"fake").expect("override binary");
    make_executable(&paths.active_binary);

    let asset_name = host_asset_name();
    let zip = zip_bytes(
        dir,
        &[("memos", NEW_BINARY), ("dist/index.html", b"new-ui")],
    )
    .await
    .expect("zip fixture");

    let mut release = linux_release(TAG, &asset_name, zip.len() as u64);
    let mut github = FakeGitHub::new(release.clone(), zip.clone());
    if with_checksum {
        let expected = checksum_text(&dir.path().join("fixture.zip"), &asset_name).await;
        let checksum_name = format!("memos-{TAG}_SHA256SUMS.txt");
        release.assets.push(AssetInfo {
            name: checksum_name,
            size: expected.len() as u64,
            download_url: "https://example.invalid/checksums.txt".to_string(),
        });
        github.release = release;
        github.checksum_url = "https://example.invalid/checksums.txt".to_string();
        github.checksum_bytes = expected.into_bytes();
    }

    let app = mock_app(state.clone());
    Fixture {
        state,
        harness_,
        github,
        ready: Arc::new(FakeBudgetedReady::new(ready_results)),
        probe: Arc::new(fixed_probe(5230)),
        app,
        asset_name,
    }
}

impl Fixture {
    async fn run(&self, asset_name: &str) {
        let ports = test_ports(
            Arc::new(self.github.clone()),
            self.ready.clone(),
            self.probe.clone(),
        );
        run_install(
            self.app.handle(),
            &self.state,
            &self.state.server_updater,
            &ports,
            InstallRequest {
                source: parse_source(DEFAULT_PRESET).expect("preset"),
                tag: TAG.to_string(),
                asset_size: self
                    .github
                    .release
                    .assets
                    .iter()
                    .find(|asset| asset.name == asset_name)
                    .map(|asset| asset.size)
                    .unwrap_or_default(),
                asset_name: asset_name.to_string(),
                glob_override: None,
            },
        )
        .await;
    }

    fn session(&self) -> super::super::session::SessionState {
        self.state.server_updater.snapshot()
    }
}

#[tokio::test]
async fn install_swaps_binary_and_clears_journal_on_healthy_gate() {
    // GIVEN a staged newer release whose gate reports the target
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![Ok(TAG.to_string())], true).await;
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);

    // WHEN the install runs THEN it succeeds in place (a stale
    // recorded spawn failure must not poison the gate)
    fx.state
        .server_status
        .record_spawn_failure(crate::runtime_config::ServerSpawnFailure {
            path: "stale".to_string(),
            error: "stale failure".to_string(),
        });
    fx.run(&fx.asset_name).await;
    assert_eq!(fx.state.server_status.spawn_failure(), None);

    // AND the override binary/dist are the new ones, the journal
    // is gone, and the bound runtime resolves to the override
    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    assert_eq!(session.result_version.as_deref(), Some(TAG));
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("active binary"),
        NEW_BINARY
    );
    assert_eq!(
        std::fs::read(paths.active_dist.join("index.html")).expect("active dist"),
        b"new-ui"
    );
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert_eq!(
        fx.state.runtime_snapshot().paths.memos_bin,
        paths.active_binary
    );

    // AND exactly one paired backup with the old binary exists
    let backups = backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("list backups");
    assert_eq!(listings.len(), 1);
    assert!(listings[0].restorable);
    let manifest = read_paired_manifest(&listings[0].dir)
        .await
        .expect("manifest");
    assert_eq!(
        manifest.binary.sha256,
        hash_file(&dir.path().join("memos-bin"))
            .await
            .expect("old hash")
    );
}

#[tokio::test]
async fn failed_health_gate_rolls_back_to_the_paired_backup() {
    // GIVEN a release whose new server never becomes ready, with
    // the restored server reporting the old version afterwards
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(
        &dir,
        vec![Err(ReadyError::NotReady), Ok("26.11.3".to_string())],
        true,
    )
    .await;
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    let db_path = db_path_of(&fx.state);

    // WHEN the install runs THEN the funnel restores the pair
    fx.run(&fx.asset_name).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::RolledBack);
    assert_eq!(session.result_version.as_deref(), Some("26.11.3"));
    assert_eq!(
        std::fs::read(&paths.active_binary).expect("restored binary"),
        b"fake"
    );
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));

    // AND the database is byte-identical to the paired backup
    let backups = backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);
    let listings = list_paired_backups(&backups).expect("list backups");
    let manifest = read_paired_manifest(&listings[0].dir)
        .await
        .expect("manifest");
    let expected_sha = manifest.database.expect("database record").sha256;
    assert_eq!(hash_file(&db_path).await.expect("db hash"), expected_sha);
}

#[tokio::test]
async fn cancel_during_download_leaves_the_old_server_untouched() {
    // GIVEN a download that stalls until cancelled, signalling
    // the cancel from inside the fake transport
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![], true).await;
    fx.github.stall_until_cancelled = true;
    let session = fx.state.server_updater.clone();
    fx.github.on_download = Some(Arc::new(move || session.signal_cancel()));
    let bound_before = fx.state.runtime_snapshot();

    // WHEN the install runs THEN it ends cancelled pre-commit
    fx.run(&fx.asset_name).await;

    assert_eq!(fx.session().phase, OperationPhase::Cancelled);
    assert_eq!(fx.state.runtime_snapshot(), bound_before);
    assert!(fx.harness_.state.journal().is_empty());
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
}

#[tokio::test]
async fn checksum_mismatch_aborts_before_any_stop() {
    // GIVEN a checksum file naming a different hash than served
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![], true).await;
    let mut fx = fx;
    fx.github.checksum_bytes = format!("{}  {}\n", "0".repeat(64), fx.asset_name).into_bytes();

    // WHEN the install runs THEN it fails at the gate with the
    // server untouched (no stop, spawn, or termination recorded)
    fx.run(&fx.asset_name).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(session.error.expect("error").contains("checksum"));
    assert!(fx.harness_.state.journal().is_empty());
}

#[tokio::test]
async fn missing_checksum_pauses_for_confirmation_then_proceeds() {
    // GIVEN a release with no checksum asset; the fake transport
    // confirms from inside the download, deterministically
    // landing the confirmation while the gate waits
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![Ok(TAG.to_string())], false).await;
    let session = fx.state.server_updater.clone();
    let paused_seen = Arc::new(AtomicBool::new(false));
    let paused_seen_for_hook = paused_seen.clone();
    fx.github.on_download = Some(Arc::new(move || {
        let session = session.clone();
        let paused_seen_ = paused_seen_for_hook.clone();
        tauri::async_runtime::spawn(async move {
            session
                .wait_for_phase(OperationPhase::AwaitingConfirmation)
                .await;
            paused_seen_.store(true, Ordering::SeqCst);
            session.confirm();
        });
    }));

    // WHEN the install runs THEN it proceeds past the pause
    // (bounded: a missed confirmation fails loudly, never hangs)
    tokio::time::timeout(std::time::Duration::from_secs(30), fx.run(&fx.asset_name))
        .await
        .expect("install should finish once confirmed");

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Succeeded);
    // Spec: the install pauses with a warning and proceeds only
    // after explicit confirmation. The confirmation hook observed
    // the AwaitingConfirmation phase before confirming, and the
    // session log shows both the pause warning and the proceeding
    // line that is emitted only after that confirmation returns.
    assert!(
        paused_seen.load(Ordering::SeqCst),
        "install never reached the AwaitingConfirmation pause"
    );
    assert!(
        session
            .log_lines
            .iter()
            .any(|line| line.contains("waiting for confirmation")),
        "logs: {:?}",
        session.log_lines
    );
    assert!(
        session
            .log_lines
            .iter()
            .any(|line| line.contains("without checksum")),
        "logs: {:?}",
        session.log_lines
    );
}

#[tokio::test]
async fn remote_config_saved_mid_download_blocks_before_any_stop() {
    // GIVEN an install whose saved config switches to remote
    // while the asset downloads (persisted from inside the fake
    // transport, gated so it lands before the download returns)
    let dir = TempDir::new().expect("tempdir");
    let mut fx = fixture(&dir, vec![], true).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let state_for_persist = fx.state.clone();
    let gate_for_task = gate.clone();
    fx.github.asset_gate = Some(gate.clone());
    fx.github.on_download = Some(Arc::new(move || {
        let state = state_for_persist.clone();
        let gate = gate_for_task.clone();
        tauri::async_runtime::spawn(async move {
            let _ = state
                .config
                .update_and_persist(|config| {
                    config.memospot.remote.enabled = Some(true);
                    config.memospot.remote.url = Some("https://example.com/".into());
                })
                .await;
            gate.notify_one();
        });
    }));

    // WHEN the install runs THEN the saved remote config blocks
    // it before anything stops or spawns
    fx.run(&fx.asset_name).await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.clone().expect("error");
    assert!(
        error.contains("remote Memos server is configured"),
        "error: {error}"
    );
    assert!(fx.harness_.state.journal().is_empty());
}

#[tokio::test]
async fn install_refuses_when_saved_config_resolves_to_a_different_database() {
    // GIVEN a bound runtime naming a different database than
    // the saved configuration resolves to (a saved-but-unapplied
    // divergence, e.g. a failed hot apply)
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![], true).await;
    let mut runtime = fx.state.runtime_snapshot();
    runtime.paths.memos_db_file = dir.path().join("elsewhere").join("memos_prod.db");
    fx.state.rebind_runtime(runtime);
    let paths = updater_paths(&fx.state.runtime_snapshot().paths.memospot_data);
    let backups_dir =
        backups_dir_for(&fx.state, &fx.state.runtime_snapshot().paths.memospot_data);

    // WHEN the install runs THEN the pre-stop gate refuses:
    // nothing stops, no backup is taken, and no journal binds
    fx.run(&fx.asset_name).await;
    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    let error = session.error.clone().expect("error");
    assert!(error.contains("different database"), "error: {error}");
    assert!(fx.harness_.state.journal().is_empty());
    assert!(matches!(read_journal(&paths).await, JournalRead::Missing));
    assert!(
        list_paired_backups(&backups_dir)
            .expect("listings")
            .is_empty()
    );
}

#[tokio::test]
async fn asset_choice_is_revalidated_server_side() {
    // GIVEN a frontend asset name the re-fetched release no
    // longer resolves to
    let dir = TempDir::new().expect("tempdir");
    let fx = fixture(&dir, vec![], true).await;

    // WHEN install starts THEN it refuses before downloading
    fx.run("memos-26.12.0-plan9-x86_64.tar.gz").await;

    let session = fx.session();
    assert_eq!(session.phase, OperationPhase::Failed);
    assert!(
        session
            .error
            .expect("error")
            .contains("no longer available")
    );
    assert!(fx.harness_.state.journal().is_empty());
}
