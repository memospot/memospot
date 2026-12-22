//! Shared harnesses for the server-updater suites: a scripted
//! GitHub port, a scripted budgeted-ready port, and app-state
//! builders over the managed-server fake process harness.

use super::commit::OperationPorts;
use super::github::{
    AssetInfo, CancelFn, GitHubError, GitHubFuture, GitHubPort, ProgressFn, ReleaseInfo,
};
use super::release::ReleaseSource;
use crate::managed_server::test_support::{Harness, bound, harness, managed_target};
use crate::paired_backup::hash_file;
use crate::readiness::ReadyError;
use crate::runtime_config::{AppState, ConfigStore};
use crate::server_status::ServerStatus;
use crate::whole_server::{BudgetedReadyPort, WholeServerPorts};
use async_zip::base::write::ZipFileWriter;
use async_zip::tokio::write::ZipFileWriter as TokioZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use config::Config;
use sea_orm::ConnectionTrait;
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::compat::FuturesAsyncWriteCompatExt;

/// Scripted GitHub port: one release, asset bytes served by URL,
/// optional checksum text, optional stall-until-cancelled asset
/// download for cancellation tests.
#[derive(Clone)]
pub(crate) struct FakeGitHub {
    pub release: ReleaseInfo,
    pub asset_url: String,
    pub asset_bytes: Vec<u8>,
    pub checksum_url: String,
    pub checksum_bytes: Vec<u8>,
    pub stall_until_cancelled: bool,
    pub download_started: Arc<Notify>,
    /// Invoked synchronously inside the asset download, before
    /// any stall loop: deterministic cancel/confirm signalling
    /// without spawning the operation under test.
    pub on_download: Option<Arc<dyn Fn() + Send + Sync>>,
    /// When set, the asset download waits for this notification
    /// before serving bytes (the callback spawns the notifier).
    pub asset_gate: Option<Arc<Notify>>,
}

impl FakeGitHub {
    pub(crate) fn new(release: ReleaseInfo, asset_bytes: Vec<u8>) -> Self {
        let asset_url = release
            .assets
            .first()
            .map(|asset| asset.download_url.clone())
            .unwrap_or_default();
        Self {
            release,
            asset_url,
            asset_bytes,
            checksum_url: String::new(),
            checksum_bytes: Vec::new(),
            stall_until_cancelled: false,
            download_started: Arc::new(Notify::new()),
            on_download: None,
            asset_gate: None,
        }
    }
}

impl GitHubPort for FakeGitHub {
    fn list_releases<'a>(
        &'a self,
        _source: &'a ReleaseSource,
        _page: u32,
    ) -> GitHubFuture<'a, Vec<ReleaseInfo>> {
        Box::pin(async move { Ok(vec![self.release.clone()]) })
    }

    fn fetch_release<'a>(
        &'a self,
        _source: &'a ReleaseSource,
        _tag: &'a str,
    ) -> GitHubFuture<'a, ReleaseInfo> {
        Box::pin(async move { Ok(self.release.clone()) })
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        _expected_size: u64,
        progress: ProgressFn,
        is_cancelled: CancelFn,
    ) -> GitHubFuture<'a, u64> {
        Box::pin(async move {
            self.download_started.notify_one();
            if url == self.asset_url
                && let Some(callback) = &self.on_download
            {
                callback();
            }
            if url == self.asset_url
                && let Some(gate) = &self.asset_gate
            {
                gate.notified().await;
            }
            if url == self.asset_url && self.stall_until_cancelled {
                loop {
                    if is_cancelled() {
                        return Err(GitHubError::Cancelled);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
            let bytes: &[u8] = if url == self.asset_url {
                &self.asset_bytes
            } else if url == self.checksum_url && !self.checksum_url.is_empty() {
                &self.checksum_bytes
            } else {
                return Err(GitHubError::NotFound);
            };
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|error| GitHubError::Io {
                        path: parent.to_path_buf(),
                        error: error.to_string(),
                    })?;
            }
            tokio::fs::write(dest, bytes)
                .await
                .map_err(|error| GitHubError::Io {
                    path: dest.to_path_buf(),
                    error: error.to_string(),
                })?;
            progress(bytes.len() as u64, bytes.len() as u64);
            Ok(bytes.len() as u64)
        })
    }
}

/// Scripted budgeted-ready outcomes, consumed in order.
pub(crate) struct FakeBudgetedReady {
    results: Mutex<VecDeque<Result<String, ReadyError>>>,
    /// Invoked synchronously inside the gate, before the
    /// scripted outcome returns: deterministic cancel signalling
    /// without spawning the operation under test.
    pub(crate) on_ready: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl FakeBudgetedReady {
    pub(crate) fn new(results: Vec<Result<String, ReadyError>>) -> Self {
        Self {
            results: Mutex::new(results.into()),
            on_ready: Mutex::new(None),
        }
    }
}

impl BudgetedReadyPort<tauri::test::MockRuntime> for FakeBudgetedReady {
    fn await_ready_budgeted<'a>(
        &'a self,
        _app: &'a tauri::AppHandle<tauri::test::MockRuntime>,
        _status: &'a ServerStatus,
        _url: &'a url::Url,
        _expected_tag: Option<&'a str>,
        _budget: std::time::Duration,
        _update_menu: bool,
        _shutting_down: &'a std::sync::atomic::AtomicBool,
    ) -> Pin<Box<dyn Future<Output = Result<String, ReadyError>> + Send + 'a>> {
        let on_ready = self.on_ready.lock().expect("on_ready lock").clone();
        if let Some(callback) = on_ready {
            callback();
        }
        let result = self
            .results
            .lock()
            .expect("ready lock")
            .pop_front()
            .unwrap_or_else(|| Ok("26.12.0".to_string()));
        Box::pin(async move { result })
    }
}

/// Ports bundle for tests with a fixed probe answer.
pub(crate) fn test_ports(
    github: Arc<FakeGitHub>,
    ready: Arc<FakeBudgetedReady>,
    probe_port: Arc<dyn Fn(u16) -> Option<u16> + Send + Sync>,
) -> OperationPorts<tauri::test::MockRuntime> {
    OperationPorts {
        github,
        whole: WholeServerPorts {
            ready,
            probe_port,
            is_debug: false,
        },
    }
}

/// MockRuntime app managing `state`, as in the restart suites.
pub(crate) fn mock_app(state: AppState) -> tauri::App<tauri::test::MockRuntime> {
    tauri::test::mock_builder()
        .manage(state)
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .expect("mock app should build")
}

/// App state over the fake managed-server harness: managed
/// target on port 5230, legacy pid record present, default
/// configuration saved at port 5230.
pub(crate) fn updater_state(dir: &TempDir, ping_answer: bool) -> (AppState, Harness) {
    let harness_ = harness(dir);
    std::fs::write(&harness_.pid_file, "4242").expect("pid file");
    let mut config = Config::default();
    config.memos.port = Some(5230);
    config.memos.normalize();
    let store = ConfigStore::new(
        config.clone(),
        config.clone(),
        dir.path().join("memospot.yaml"),
    );
    let server = bound(
        dir,
        &harness_,
        managed_target(),
        config.memos.clone(),
        ping_answer,
    );
    let state = AppState::new(server, store);
    // Align the bound runtime with what resolve_runtime produces
    // for the default config (data dir = Memospot data dir, prod
    // database file), which the synthetic fixture runtime does
    // not guarantee.
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_data = runtime.paths.memospot_data.clone();
    runtime.paths.memos_db_file = runtime.paths.memospot_data.join("memos_prod.db");
    state.rebind_runtime(runtime);
    (state, harness_)
}

/// Create a real WAL-mode database with one memo row.
pub(crate) async fn write_database(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("db parent dir");
    }
    tokio::fs::write(path, b"").await.expect("write db file");
    let conn = crate::sqlite::get_database_connection(path)
        .await
        .expect("connect");
    for statement in [
        "PRAGMA journal_mode=WAL;",
        "CREATE TABLE memo (id INTEGER PRIMARY KEY, body TEXT);",
        "INSERT INTO memo (body) VALUES ('paired');",
    ] {
        conn.execute_unprepared(statement).await.expect("statement");
    }
    conn.close().await.expect("close");
}

/// Build a deflate zip fixture file and return its bytes.
pub(crate) async fn zip_bytes(
    dir: &TempDir,
    entries: &[(&str, &[u8])],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = dir.path().join("fixture.zip");
    let file = tokio::fs::File::create(&path).await?;
    let mut writer: TokioZipFileWriter<tokio::fs::File> = ZipFileWriter::with_tokio(file);
    for (name, bytes) in entries {
        let builder = ZipEntryBuilder::new((*name).to_string().into(), Compression::Deflate);
        let entry_writer = writer.write_entry_stream(builder).await?;
        let mut compat = entry_writer.compat_write();
        tokio::io::AsyncWriteExt::write_all(&mut compat, bytes).await?;
        compat.into_inner().close().await?;
    }
    writer.close().await?;
    Ok(tokio::fs::read(&path).await?)
}

/// `hash  filename` checksum text for fixture bytes at `path`.
pub(crate) async fn checksum_text(path: &Path, asset_name: &str) -> String {
    format!(
        "{}  {asset_name}\n",
        hash_file(path).await.expect("hash fixture")
    )
}

/// One memospot-builds-shaped asset + release pair for tests.
pub(crate) fn linux_release(tag: &str, asset_name: &str, asset_size: u64) -> ReleaseInfo {
    ReleaseInfo {
        tag: tag.to_string(),
        published_at: Some("2026-12-20T00:00:00Z".to_string()),
        prerelease: false,
        assets: vec![AssetInfo {
            name: asset_name.to_string(),
            size: asset_size,
            download_url: format!("https://example.invalid/{asset_name}"),
        }],
    }
}

pub(crate) fn fixed_probe(port: u16) -> impl Fn(u16) -> Option<u16> + Send + Sync {
    move |_| Some(port)
}

pub(crate) fn db_path_of(state: &AppState) -> PathBuf {
    state.runtime_snapshot().paths.memos_db_file.clone()
}

/// Mark a fixture binary executable on Unix.
pub(crate) fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("executable");
    }
    #[cfg(not(unix))]
    let _ = path;
}
