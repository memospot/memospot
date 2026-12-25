use super::*;
use crate::server_updater::github::AssetInfo;
use crate::server_updater::journal::updater_paths;
use crate::server_updater::session::OperationKind;
use crate::server_updater::test_support::{
    FakeGitHub, checksum_text, linux_release, updater_state, zip_bytes,
};
use tempfile::TempDir;

#[tokio::test]
async fn prepare_stages_verified_binary_and_dist() {
    // GIVEN a zip asset with a matching release checksum
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_) = updater_state(&dir, false);
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let zip = zip_bytes(&dir, &[("memos", b"bin-bytes"), ("dist/a.js", b"js")])
        .await
        .expect("zip fixture");
    let mut release = linux_release(
        "26.12.0",
        "memos-26.12.0-linux-x86_64.tar.gz",
        zip.len() as u64,
    );
    let expected = checksum_text(
        &dir.path().join("fixture.zip"),
        "memos-26.12.0-linux-x86_64.tar.gz",
    )
    .await;
    release.assets.push(AssetInfo {
        name: "memos-26.12.0_SHA256SUMS.txt".to_string(),
        size: expected.len() as u64,
        download_url: "https://example.invalid/checksums.txt".to_string(),
    });
    let mut github = FakeGitHub::new(release.clone(), zip);
    github.checksum_url = "https://example.invalid/checksums.txt".to_string();
    github.checksum_bytes = expected.into_bytes();
    let asset = release.assets[0].clone();
    let checksum = release.assets[1].clone();

    // WHEN staged THEN binary and dist are ready with the
    // verified hash over the extracted binary
    let session = state.server_updater.clone();
    session.begin(OperationKind::Install).expect("begin");
    let staged = prepare_staged(&state, &session, &github, &paths, &asset, Some(&checksum))
        .await
        .expect("prepare");
    assert_eq!(
        std::fs::read(&staged.binary_path).expect("binary"),
        b"bin-bytes"
    );
    assert!(staged.dist_dir.is_some());
    assert_eq!(
        staged.binary_sha256,
        "4a5d2e70b64684154e0da9ca25d8e2aaaa506ab8851063085766d8dddcefd84d"
    );
    assert!(staged.staging_dir.exists());
}

#[tokio::test]
async fn prepare_rejects_checksum_mismatch_and_cleans_staging() {
    // GIVEN a checksum file whose hash does not match the asset
    let dir = TempDir::new().expect("tempdir");
    let (state, _harness_) = updater_state(&dir, false);
    let paths = updater_paths(&state.runtime_snapshot().paths.memospot_data);
    let zip = zip_bytes(&dir, &[("memos", b"bin-bytes")])
        .await
        .expect("zip fixture");
    let mut release = linux_release(
        "26.12.0",
        "memos-26.12.0-linux-x86_64.tar.gz",
        zip.len() as u64,
    );
    release.assets.push(AssetInfo {
        name: "checksums.txt".to_string(),
        size: 80,
        download_url: "https://example.invalid/checksums.txt".to_string(),
    });
    let mut github = FakeGitHub::new(release.clone(), zip);
    github.checksum_url = "https://example.invalid/checksums.txt".to_string();
    github.checksum_bytes =
        format!("{}  memos-26.12.0-linux-x86_64.tar.gz\n", "f".repeat(64)).into_bytes();
    let asset = release.assets[0].clone();
    let checksum = release.assets[1].clone();

    // WHEN staged THEN the mismatch aborts and staging is gone
    let session = state.server_updater.clone();
    session.begin(OperationKind::Install).expect("begin");
    let result =
        prepare_staged(&state, &session, &github, &paths, &asset, Some(&checksum)).await;
    assert!(matches!(result, Err(PrepareError::ChecksumMismatch)));
    let remaining = std::fs::read_dir(&paths.staging_dir)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false);
    assert!(!remaining, "staging must be cleaned on failure");
}
