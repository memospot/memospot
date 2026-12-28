use super::super::*;
use super::support::*;
use crate::managed_server::{
    CheckpointOutcome, RecoveryClearKind, RecoveryOutcome, StopOutcome,
};

#[tokio::test]
async fn corrupt_binary_backup_is_refused_without_touching_destinations() {
    // GIVEN a paired backup whose stored binary archive was
    // tampered with (truncated, so its size no longer matches
    // the manifest's stored size)
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    std::fs::write(
        backup_dir.join(format!("{}.zst.zip", manifest.binary.file_name)),
        b"tampered",
    )
    .expect("tamper");

    // WHEN verification and restore run THEN both refuse and
    // the destination binary is untouched
    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(destination.override_binary_path.parent().expect("parent"))
        .expect("override dir");
    std::fs::write(&destination.override_binary_path, b"sentinel").expect("sentinel");

    let verify_error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(verify_error, BackupError::Io { .. }));
    let restore_error =
        restore_paired_backup(&backup_dir, &destination, verified_not_running_proof())
            .await
            .expect_err("restore must refuse");
    assert!(matches!(restore_error, BackupError::Io { .. }));
    assert_eq!(
        std::fs::read(&destination.override_binary_path).expect("binary"),
        b"sentinel"
    );
}

#[tokio::test]
async fn decompressed_binary_hash_mismatch_is_refused() {
    // GIVEN a paired backup whose manifest records a binary
    // hash different from the archived bytes' hash (the archive
    // itself intact and correctly sized)
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    let manifest_path = backup_dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    value["binary"]["sha256"] = "0".repeat(64).into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");

    // WHEN verification runs THEN the streamed decompressed
    // hash refuses as a binary hash mismatch
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(
        error,
        BackupError::HashMismatch {
            artifact: "binary",
            ..
        }
    ));
}

#[tokio::test]
async fn tampered_dist_archive_is_refused() {
    // GIVEN a paired backup whose stored dist archive was
    // tampered with
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    std::fs::write(backup_dir.join("dist.zst.zip"), b"tampered").expect("tamper");

    // WHEN verification runs THEN it refuses before any hash
    // comparison: the archive no longer matches its recorded
    // stored size
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(error, BackupError::Io { .. }));
}

#[tokio::test]
async fn dist_tree_hash_mismatch_is_refused() {
    // GIVEN a paired backup whose manifest records a dist tree
    // hash different from the archived tree's recomputed hash
    // (the archive itself intact, correctly sized, and in
    // sorted entry order)
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    let manifest_path = backup_dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    value["dist"]["tree_hash"] = "0".repeat(64).into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");

    // WHEN verification runs THEN the recombined tree hash
    // refuses as a dist hash mismatch
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(
        error,
        BackupError::HashMismatch {
            artifact: "dist",
            ..
        }
    ));
}

#[tokio::test]
async fn crafted_dist_traversal_entry_is_refused() {
    // GIVEN a crafted dist archive whose entry escapes the dist
    // root (../escape), with a manifest describing it: the
    // entry-set validation must refuse it before any extraction
    // path is built from the name
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    craft_dist_archive(
        &backup_dir,
        &[
            ("../escape", b"x", 0o100644),
            ("index.html", b"y", 0o100644),
        ],
    )
    .await;

    // WHEN verification and restore run THEN both refuse and
    // no destination artifact is installed
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse traversal entry");
    assert!(matches!(error, BackupError::Io { .. }));
    let destination = layout.destination(&manifest);
    let error = restore_paired_backup(&backup_dir, &destination, verified_not_running_proof())
        .await
        .expect_err("restore must refuse traversal entry");
    assert!(matches!(error, BackupError::Io { .. }));
    assert!(!destination.override_binary_path.exists());
}

#[tokio::test]
async fn crafted_dist_link_entry_is_refused() {
    // GIVEN a crafted dist archive holding a symlink entry,
    // with a manifest describing it as a regular file
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    craft_dist_archive(&backup_dir, &[("link", b"target", 0o120777)]).await;

    // WHEN verification runs THEN the link entry refuses as a
    // malformed archive instead of ever reaching extraction
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse link entry");
    assert!(matches!(error, BackupError::Io { .. }));
}

#[tokio::test]
async fn separator_variant_duplicate_dist_entries_are_refused() {
    // GIVEN a crafted dist archive holding the same destination
    // path twice under separator variants (a/b and a//b), with a
    // manifest whose tree hash covers both raw names: without
    // name normalization the duplicate check passes and restore
    // extraction would silently drop one entry's bytes
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    craft_dist_archive(
        &backup_dir,
        &[("a//b", b"two", 0o100644), ("a/b", b"one", 0o100644)],
    )
    .await;

    // WHEN verification runs THEN the separator-variant
    // duplicates refuse as a malformed archive
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse separator-variant duplicates");
    assert!(matches!(error, BackupError::Io { .. }));
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn case_variant_duplicate_dist_entries_are_refused_on_case_insensitive_platforms() {
    // GIVEN a crafted dist archive holding App.js and app.js,
    // with a manifest whose tree hash covers both names: on
    // default case-insensitive Windows/macOS volumes the two
    // entries extract onto the same file, so verification must
    // refuse them as duplicates (on Linux they are legitimately
    // distinct files and this test does not apply)
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    craft_dist_archive(
        &backup_dir,
        &[("app.js", b"two", 0o100644), ("App.js", b"one", 0o100644)],
    )
    .await;

    // WHEN verification runs THEN the case-variant duplicates
    // refuse as a malformed archive instead of extracting onto
    // one destination file
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse case-variant duplicates");
    assert!(matches!(error, BackupError::Io { .. }));
}

#[tokio::test]
async fn newer_schema_backup_lists_unrestorable_and_refuses_restore() {
    // GIVEN a backup whose manifest declares a newer schema
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    let manifest_path = backup_dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    value["schema_version"] = 99.into();
    // Also break the current shape (a required field removed), as
    // a real newer schema would: detection must come from the probe.
    value
        .as_object_mut()
        .expect("manifest object")
        .remove("binary");
    // And a probe-visible field retyped to another JSON type.
    value["created_at"] = 42.into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");

    // WHEN listing and verifying THEN it lists as unrestorable and
    // verification refuses with the typed schema error
    let listings = list_paired_backups(&layout.backups_dir).expect("list");
    assert_eq!(listings.len(), 1);
    assert!(!listings[0].restorable);
    assert_eq!(listings[0].schema_version, 99);
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(
        error,
        BackupError::UnrestorableSchema { found: 99, .. }
    ));
}

#[tokio::test]
async fn uncompressed_v1_pair_lists_unrestorable_and_refuses_verification() {
    // GIVEN a pre-release v1 pair: schema 1 manifest with raw,
    // uncompressed artifact copies, as the old format stored them
    let layout = layout(true, true).await;
    let paired = layout.backups_dir.join("paired");
    let v1_dir = paired.join("paired-20250101000000-0.25.0-0.26.0-abcdef");
    std::fs::create_dir_all(&v1_dir).expect("v1 dir");
    std::fs::write(v1_dir.join("memos"), BINARY_BYTES).expect("raw binary");
    std::fs::write(
        v1_dir.join("manifest.json"),
        r#"{"schema_version": 1, "backup_id": "paired-20250101000000-0.25.0-0.26.0-abcdef", "created_at": "2025-01-01T00:00:00Z", "kind": "paired", "mode": "prod", "from_version": "0.25.0", "to_version": "0.26.0", "binary_origin": "override", "binary_source": {"repo": null, "asset": null}, "binary": {"file_name": "memos", "sha256": "x", "size": 5}, "database": null, "dist": null, "source_db_path": "/data/memos_prod.db", "source_dist_path": null}"#,
    )
    .expect("v1 manifest");

    // WHEN listing and verifying THEN the v1 pair is not
    // grandfathered: it lists unrestorable at schema 1 and
    // verification refuses its unsupported schema
    let listings = list_paired_backups(&layout.backups_dir).expect("list");
    assert_eq!(listings.len(), 1);
    assert!(!listings[0].restorable);
    assert_eq!(listings[0].schema_version, 1);
    let error = verify_paired_backup(&v1_dir)
        .await
        .expect_err("verify must refuse v1");
    assert!(matches!(
        error,
        BackupError::UnrestorableSchema { found: 1, .. }
    ));
}

#[tokio::test]
async fn manifest_artifact_name_escaping_the_backup_dir_is_refused() {
    // GIVEN a manifest whose binary name traverses outside the
    // backup directory (pointing at a real file with matching
    // content), as a crafted backup would
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    let outside = layout.dir.path().join("outside-secret");
    std::fs::write(&outside, BINARY_BYTES).expect("outside fixture");
    let manifest_path = backup_dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("manifest json");
    value["binary"]["file_name"] = "../outside-secret".into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");

    // WHEN verification runs THEN the escaping name is refused
    // before any file outside the backup directory is read staged
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse traversal");
    assert!(matches!(
        error,
        BackupError::InvalidArtifactName(name) if name == "../outside-secret"
    ));

    let destination = layout.destination(&manifest);
    let error = restore_paired_backup(&backup_dir, &destination, verified_not_running_proof())
        .await
        .expect_err("restore must refuse traversal");
    assert!(matches!(error, BackupError::InvalidArtifactName(_)));
    assert!(!destination.override_binary_path.exists());

    // AND a Windows drive-prefixed name (no separator) is likewise
    // refused/contained: invalid on Windows, a plain missing
    // artifact inside the backup directory on Unix — never a read
    // of the outside file as the binary
    value["binary"]["file_name"] = "C:outside-secret".into();
    std::fs::write(&manifest_path, value.to_string()).expect("rewrite manifest");
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse drive-prefixed name");
    assert!(matches!(
        error,
        BackupError::InvalidArtifactName(_) | BackupError::ArtifactMissing(_)
    ));
}

#[test]
fn stopped_proof_requires_a_strong_stop_or_recovery_clear() {
    // GIVEN every stop outcome kind
    // THEN only a checkpoint-verified clean stop and a positively
    // verified not-running stop prove the database is free; an
    // unverified checkpoint, a survivor, and a refused stop do not
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::CleanStop {
            checkpoint: CheckpointOutcome::Verified,
        })
        .map(|proof| proof.kind()),
        Some(StoppedProofKind::CleanStopVerifiedCheckpoint)
    );
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::CleanStop {
            checkpoint: CheckpointOutcome::Failed("boom".to_string()),
        }),
        None
    );
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::CleanStop {
            checkpoint: CheckpointOutcome::NotRun,
        }),
        None
    );
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::SurvivorPossible),
        None
    );
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::UnverifiedRefused),
        None
    );
    assert_eq!(
        StoppedProof::from_stop_outcome(&StopOutcome::VerifiedNotRunning)
            .map(|proof| proof.kind()),
        Some(StoppedProofKind::VerifiedNotRunning)
    );

    // AND recovery clears prove it while blocks and unmanaged
    // responders do not
    for kind in [
        RecoveryClearKind::TerminatedVerified,
        RecoveryClearKind::NoRecord,
        RecoveryClearKind::RecordGoneNoResponder,
        RecoveryClearKind::VerifiedOtherNoResponder,
    ] {
        assert_eq!(
            StoppedProof::from_recovery_outcome(&RecoveryOutcome::Clear(kind))
                .map(|proof| proof.kind()),
            Some(StoppedProofKind::RecoveryClear(kind))
        );
    }
    // AND an unverifiable-identity clear proves nothing about
    // ownership (a hung orphan answers no ping either), so it
    // can never become a restore proof
    assert_eq!(
        StoppedProof::from_recovery_outcome(&RecoveryOutcome::Clear(
            RecoveryClearKind::UnverifiableNoResponder
        )),
        None
    );
    assert_eq!(
        StoppedProof::from_recovery_outcome(&RecoveryOutcome::Blocked {
            pid: 1,
            port: 5230,
            executable: PathBuf::from("memos"),
        }),
        None
    );
    assert_eq!(
        StoppedProof::from_recovery_outcome(&RecoveryOutcome::UnmanagedResponder {
            port: 5230
        }),
        None
    );
}
