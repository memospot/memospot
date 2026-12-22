//! Shared fixtures for the manager operation suites: the fake
//! managed-server harness state with a seeded override tier, a
//! real WAL database, and helpers to grow paired backups at
//! distinct versions.

use crate::backup_manager::session::{BackupManagerSession, ManagerOperationKind};
use crate::paired_backup::{
    BinaryOrigin, BinarySource, CreatePairedBackup, PairedBackupManifest, create_paired_backup,
};
use crate::readiness::ReadyError;
use crate::runtime_config::AppState;
use crate::server_updater::journal::updater_paths;
use crate::server_updater::test_support::{
    FakeBudgetedReady, db_path_of, fixed_probe, make_executable, mock_app, updater_state,
    write_database,
};
use crate::whole_server::{WholeServerPorts, backups_dir_for};
use sea_orm::ConnectionTrait;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::test::MockRuntime;
use tempfile::TempDir;

pub(super) struct Fixture {
    pub(super) state: AppState,
    pub(super) harness_: crate::managed_server::test_support::Harness,
    pub(super) app: tauri::App<MockRuntime>,
    pub(super) ready: Arc<FakeBudgetedReady>,
    pub(super) ports: WholeServerPorts<MockRuntime>,
}

pub(super) async fn fixture(
    dir: &TempDir,
    ready_results: Vec<Result<String, ReadyError>>,
) -> Fixture {
    let (state, harness_) = updater_state(dir, false);
    make_executable(&state.runtime_snapshot().paths.memos_bin);
    state.server_status.record_version("26.11.3".to_string());
    write_database(&db_path_of(&state)).await;
    let data_dir = state.runtime_snapshot().paths.memospot_data.clone();
    std::fs::create_dir_all(data_dir.join("dist")).expect("dist dir");
    std::fs::write(data_dir.join("dist").join("index.html"), b"old-ui").expect("dist fixture");
    // Seed the override tier so commit-leg resolutions find a
    // binary without a bundled sidecar on this machine.
    let paths = updater_paths(&data_dir);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"fake").expect("override binary");
    make_executable(&paths.active_binary);
    // Align the bound runtime with what startup resolution
    // produces (the override tier), as updater_state does for
    // the database path: the create binary pin compares them.
    let mut runtime = state.runtime_snapshot();
    runtime.paths.memos_bin = paths.active_binary.clone();
    state.rebind_runtime(runtime);
    let app = mock_app(state.clone());
    let ready = Arc::new(FakeBudgetedReady::new(ready_results));
    Fixture {
        state,
        harness_,
        app,
        ready: ready.clone(),
        ports: WholeServerPorts {
            ready,
            probe_port: Arc::new(fixed_probe(5230)),
            is_debug: false,
        },
    }
}

impl Fixture {
    pub(super) fn session(&self) -> crate::backup_manager::session::BackupManagerSessionState {
        self.state.backup_manager.snapshot()
    }

    pub(super) fn backups_dir(&self) -> PathBuf {
        backups_dir_for(
            &self.state,
            &self.state.runtime_snapshot().paths.memospot_data,
        )
    }

    pub(super) fn journal(&self) -> Vec<String> {
        self.harness_.state.journal()
    }
}

/// Claim the manager session exactly as the command entry
/// does (synchronous `begin`, typed refusal when busy), so
/// tests cross the same seam as production commands.
pub(super) fn claim(fx: &Fixture, kind: ManagerOperationKind) -> BackupManagerSession {
    let session = fx.state.backup_manager.clone();
    session.begin(kind).expect("claim session");
    session
}

pub(super) async fn insert_row(db: &Path, body: &str) {
    let conn = crate::sqlite::get_database_connection(db)
        .await
        .expect("connect");
    conn.execute_unprepared("PRAGMA journal_mode=WAL;")
        .await
        .expect("wal mode");
    conn.execute_unprepared(&format!("INSERT INTO memo (body) VALUES ('{body}');"))
        .await
        .expect("insert");
    conn.close().await.expect("close");
}

/// Create one paired backup of the fixture's current database
/// with a distinct binary file, at the given version pair.
pub(super) async fn create_backup_at(
    fx: &Fixture,
    dir: &TempDir,
    version: &str,
    binary_bytes: &[u8],
) -> PairedBackupManifest {
    let binary_path = dir.path().join(format!("target-memos-{version}"));
    std::fs::write(&binary_path, binary_bytes).expect("target binary");
    make_executable(&binary_path);
    create_paired_backup(&CreatePairedBackup {
        backups_dir: fx.backups_dir(),
        database_path: db_path_of(&fx.state),
        binary_path,
        dist_source: Some(fx.state.runtime_snapshot().paths.memospot_data.clone()),
        mode: "prod".to_string(),
        from_version: Some(version.to_string()),
        to_version: Some(version.to_string()),
        binary_origin: BinaryOrigin::Override,
        binary_source: BinarySource::default(),
    })
    .await
    .expect("create paired backup")
}

pub(super) fn backup_db_bytes(fx: &Fixture, manifest: &PairedBackupManifest) -> Vec<u8> {
    let dir = fx.backups_dir().join("paired").join(&manifest.backup_id);
    let database = manifest.database.as_ref().expect("database record");
    std::fs::read(dir.join(&database.file_name)).expect("backup db")
}
