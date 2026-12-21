use super::super::*;
use super::support::*;
use crate::managed_server::{
    CheckpointOutcome, RecoveryClearKind, RecoveryOutcome, StopOutcome,
};

#[tokio::test]
async fn corrupt_binary_backup_is_refused_without_touching_destinations() {
    // GIVEN a paired backup whose binary copy was tampered with
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    std::fs::write(backup_dir.join(&manifest.binary.file_name), b"tampered").expect("tamper");

    // WHEN verification and restore run THEN both refuse on the
    // binary hash and the destination binary is untouched
    let destination = layout.destination(&manifest);
    std::fs::create_dir_all(destination.override_binary_path.parent().expect("parent"))
        .expect("override dir");
    std::fs::write(&destination.override_binary_path, b"sentinel").expect("sentinel");

    let verify_error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(
        verify_error,
        BackupError::HashMismatch {
            artifact: "binary",
            ..
        }
    ));
    let restore_error =
        restore_paired_backup(&backup_dir, &destination, verified_not_running_proof())
            .await
            .expect_err("restore must refuse");
    assert!(matches!(
        restore_error,
        BackupError::HashMismatch {
            artifact: "binary",
            ..
        }
    ));
    assert_eq!(
        std::fs::read(&destination.override_binary_path).expect("binary"),
        b"sentinel"
    );
}

#[tokio::test]
async fn tampered_dist_tree_is_refused() {
    // GIVEN a paired backup whose dist tree was tampered with
    let layout = layout(true, true).await;
    let manifest = create_paired_backup(&layout.request())
        .await
        .expect("paired backup");
    let backup_dir = layout.backup_dir(&manifest);
    std::fs::write(backup_dir.join("dist").join("index.html"), b"tampered").expect("tamper");

    // WHEN verification runs THEN it refuses on the dist tree hash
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
    value["schema_version"] = 2.into();
    // Also break the v1 shape (a required field removed), as a
    // real newer schema would: detection must come from the probe.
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
    assert_eq!(listings[0].schema_version, 2);
    let error = verify_paired_backup(&backup_dir)
        .await
        .expect_err("verify must refuse");
    assert!(matches!(
        error,
        BackupError::UnrestorableSchema { found: 2, .. }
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
