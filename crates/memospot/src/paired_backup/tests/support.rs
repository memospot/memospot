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
        std::fs::create_dir_all(working_dir.join("dist").join("empty-dir")).expect("empty dir");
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

/// Replace a backup's dist archive with crafted zstd entries
/// (`(name, bytes, unix_mode)` each) and rewrite its manifest
/// dist record (count, total, tree hash over the sorted raw
/// entry names, stored size) to match, as an attacker-supplied
/// backup would present itself.
pub(super) async fn craft_dist_archive(backup_dir: &Path, entries: &[(&str, &[u8], u16)]) {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    use tokio_util::compat::FuturesAsyncWriteCompatExt;

    let dist_zip = backup_dir.join("dist.zst.zip");
    let file = tokio::fs::File::create(&dist_zip)
        .await
        .expect("dist archive");
    let mut writer = async_zip::base::write::ZipFileWriter::with_tokio(file);
    for &(name, bytes, mode) in entries {
        let entry_writer = writer
            .write_entry_stream(
                async_zip::ZipEntryBuilder::new(
                    name.to_string().into(),
                    async_zip::Compression::Zstd,
                )
                .unix_permissions(mode),
            )
            .await
            .expect("entry");
        let mut entry_compat = entry_writer.compat_write();
        entry_compat.write_all(bytes).await.expect("entry bytes");
        entry_compat
            .into_inner()
            .close()
            .await
            .expect("close entry");
    }
    let mut file = writer.close().await.expect("close archive").into_inner();
    file.flush().await.expect("flush archive");

    let mut sorted: Vec<(&str, &[u8], u16)> = entries.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(right.0));
    let mut lines = String::new();
    let mut total_size = 0u64;
    for (name, bytes, _) in &sorted {
        total_size += bytes.len() as u64;
        lines.push_str(&format!(
            "{name}\0{}\n",
            super::super::tree::hex_lower(&Sha256::digest(bytes))
        ));
    }
    let tree_hash = super::super::tree::hex_lower(&Sha256::digest(lines.as_bytes()));
    let manifest_path = backup_dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    value["dist"]["file_count"] = entries.len().into();
    value["dist"]["total_size"] = total_size.into();
    value["dist"]["tree_hash"] = tree_hash.into();
    value["dist"]["stored_size"] = std::fs::metadata(&dist_zip).expect("archive").len().into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");
}
