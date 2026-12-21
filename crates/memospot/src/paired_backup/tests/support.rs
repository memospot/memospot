//! Shared fixtures for the paired-backup suites.

use super::super::*;
use crate::managed_server::{CheckpointOutcome, StopOutcome};
use sea_orm::ConnectionTrait;
use std::path::Path;
use tempfile::TempDir;

pub(super) fn verified_not_running_proof() -> StoppedProof {
    StoppedProof::from_stop_outcome(&StopOutcome::VerifiedNotRunning).expect("proof")
}

pub(super) fn verified_checkpoint_proof() -> StoppedProof {
    StoppedProof::from_stop_outcome(&StopOutcome::CleanStop {
        checkpoint: CheckpointOutcome::Verified,
    })
    .expect("proof")
}

pub(super) const BINARY_BYTES: &[u8] = b"fake memos server binary";
pub(super) const INDEX_HTML: &[u8] = b"<html>dist index</html>";
pub(super) const APP_JS: &[u8] = b"console.log('app');";

/// Create a real WAL-mode database whose row lives in the WAL until
/// checkpointed, as a stopped server leaves it.
pub(super) async fn write_database(path: &Path) {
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

pub(super) struct Layout {
    pub(super) dir: TempDir,
    pub(super) backups_dir: PathBuf,
    pub(super) database_path: PathBuf,
    pub(super) binary_path: PathBuf,
    pub(super) working_dir: PathBuf,
}

impl Layout {
    pub(super) fn request(&self) -> CreatePairedBackup {
        CreatePairedBackup {
            backups_dir: self.backups_dir.clone(),
            database_path: self.database_path.clone(),
            binary_path: self.binary_path.clone(),
            dist_source: Some(self.working_dir.clone()),
            mode: "prod".to_string(),
            from_version: Some("0.25.0".to_string()),
            to_version: Some("0.26.0".to_string()),
            binary_origin: BinaryOrigin::Override,
            binary_source: BinarySource {
                repo: Some("usememos/memos".to_string()),
                asset: Some("memos_0.26.0_linux_amd64.tar.gz".to_string()),
            },
        }
    }

    pub(super) fn backup_dir(&self, manifest: &PairedBackupManifest) -> PathBuf {
        self.backups_dir.join("paired").join(&manifest.backup_id)
    }

    pub(super) fn destination(&self, manifest: &PairedBackupManifest) -> RestoreDestination {
        let active = self.dir.path().join("override-active");
        RestoreDestination {
            database_path: manifest.source_db_path.clone(),
            override_binary_path: active.join(&manifest.binary.file_name),
            override_dist_path: active.join("dist"),
        }
    }
}

pub(super) async fn layout(with_database: bool, with_dist: bool) -> Layout {
    let dir = TempDir::new().expect("tempdir");
    let database_path = dir.path().join("data").join("memos_prod.db");
    std::fs::create_dir_all(database_path.parent().expect("parent")).expect("data dir");
    if with_database {
        write_database(&database_path).await;
    }
    let binary_path = dir.path().join("install").join("memos");
    std::fs::create_dir_all(binary_path.parent().expect("parent")).expect("install dir");
    std::fs::write(&binary_path, BINARY_BYTES).expect("binary fixture");
    let working_dir = dir.path().join("working");
    if with_dist {
        std::fs::create_dir_all(working_dir.join("dist").join("assets")).expect("dist dir");
        std::fs::write(working_dir.join("dist").join("index.html"), INDEX_HTML)
            .expect("index fixture");
        std::fs::write(
            working_dir.join("dist").join("assets").join("app.js"),
            APP_JS,
        )
        .expect("app fixture");
    }
    Layout {
        backups_dir: dir.path().join("backups"),
        dir,
        database_path,
        binary_path,
        working_dir,
    }
}
