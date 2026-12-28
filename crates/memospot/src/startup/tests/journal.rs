//! Server-updater journal classification at startup.

use super::super::*;
use super::support::{blocked_ports, config_with_port, fixture, inputs, stub_ports};
use crate::paired_backup::BinarySource;
use crate::server_updater::journal::{
    ActiveOrigin, Journal, JournalPhase, hash_binary_sync, updater_paths,
};

fn resolved_db_path(fixture: &super::support::Fixture) -> PathBuf {
    let config = config_with_port(4243);
    resolve_runtime(
        &config,
        &fixture.memospot_data,
        &fixture.memospot_cwd,
        "1.2.3",
        false,
    )
    .expect("resolve runtime")
    .paths
    .memos_db_file
}

fn write_journal(fixture: &super::support::Fixture, journal: &Journal) {
    let paths = updater_paths(&fixture.memospot_data);
    std::fs::create_dir_all(&paths.root).expect("journal dir");
    std::fs::write(
        &paths.journal_file,
        serde_json::to_string_pretty(journal).expect("serialize journal"),
    )
    .expect("write journal");
}

fn sample_journal(
    fixture: &super::support::Fixture,
    phase: JournalPhase,
    backup_sha: &str,
    target_sha: &str,
) -> Journal {
    let paths = updater_paths(&fixture.memospot_data);
    Journal {
        schema_version: crate::server_updater::journal::JOURNAL_SCHEMA_VERSION,
        phase,
        backup_id: "paired-test".to_string(),
        safety_backup_id: None,
        backups_dir: fixture.memospot_data.join("backups"),
        database_file: resolved_db_path(fixture),
        override_binary: paths.active_binary.clone(),
        override_dist: paths.active_dist,
        target_binary_path: paths.active_binary,
        target_tag: "26.12.0".to_string(),
        target_binary_sha256: target_sha.to_string(),
        backup_binary_sha256: backup_sha.to_string(),
        port: 4243,
        source_repo: "memospot/memos-builds".to_string(),
        asset_name: "memos-26.12.0-linux-x86_64.tar.gz".to_string(),
        binary_source: BinarySource::default(),
        origin: ActiveOrigin::Install,
        from_version: Some("26.11.3".to_string()),
    }
}

fn resolve_with_blocked_orphan(
    fixture: &super::support::Fixture,
) -> Result<StartupPlan, StartupError> {
    resolve(inputs(
        fixture,
        blocked_ports(config_with_port(4243)),
        false,
        false,
    ))
}

fn resolve_with_clear_orphan(
    fixture: &super::support::Fixture,
) -> Result<StartupPlan, StartupError> {
    resolve(inputs(
        fixture,
        stub_ports(config_with_port(4243), Some),
        false,
        false,
    ))
}

#[test]
fn active_journal_suppresses_orphan_abort_into_recovery_required() {
    // GIVEN a swapped journal and a blocked orphan recovery
    // (which would normally abort startup with a panic dialog)
    let fixture = fixture();
    write_journal(
        &fixture,
        &sample_journal(
            &fixture,
            JournalPhase::Swapped,
            &"b".repeat(64),
            &"a".repeat(64),
        ),
    );

    // WHEN resolved THEN recovery-required is planned instead
    let plan = resolve_with_blocked_orphan(&fixture).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::RecoveryRequired);
}

#[test]
fn corrupt_journal_is_recovery_required() {
    // GIVEN a torn journal file and a blocked orphan
    let fixture = fixture();
    let paths = updater_paths(&fixture.memospot_data);
    std::fs::create_dir_all(&paths.root).expect("journal dir");
    std::fs::write(&paths.journal_file, "{torn").expect("corrupt journal");

    // WHEN resolved THEN recovery-required, no abort
    let plan = resolve_with_blocked_orphan(&fixture).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::RecoveryRequired);
}

#[test]
fn backed_up_journal_auto_clears_only_pre_swap() {
    // GIVEN a backed_up journal with no override file (crash
    // before the swap marker)
    let fixture_a = fixture();
    write_journal(
        &fixture_a,
        &sample_journal(
            &fixture_a,
            JournalPhase::BackedUp,
            &"b".repeat(64),
            &"a".repeat(64),
        ),
    );

    // WHEN resolved THEN auto-clear is planned
    let plan = resolve_with_clear_orphan(&fixture_a).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::AutoClear);

    // AND with the override still hashing to the backup binary
    let fixture_b = fixture();
    let paths = updater_paths(&fixture_b.memospot_data);
    std::fs::create_dir_all(&paths.active_dir).expect("active dir");
    std::fs::write(&paths.active_binary, b"backup-bytes").expect("override binary");
    let backup_sha = hash_binary_sync(&paths.active_binary)
        .expect("hash")
        .expect("present");
    write_journal(
        &fixture_b,
        &sample_journal(
            &fixture_b,
            JournalPhase::BackedUp,
            &backup_sha,
            &"a".repeat(64),
        ),
    );
    let plan = resolve_with_clear_orphan(&fixture_b).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::AutoClear);

    // AND with the override already at the target hash the
    // journal describes a begun swap: recovery-required
    let mut journal = sample_journal(
        &fixture_b,
        JournalPhase::BackedUp,
        &"b".repeat(64),
        &backup_sha,
    );
    journal.target_binary_sha256 = backup_sha;
    write_journal(&fixture_b, &journal);
    let plan = resolve_with_blocked_orphan(&fixture_b).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::RecoveryRequired);
}

#[test]
fn backed_up_journal_with_database_drift_is_recovery_required() {
    // GIVEN a backed_up journal whose recorded database moved
    let fixture = fixture();
    let mut journal = sample_journal(
        &fixture,
        JournalPhase::BackedUp,
        &"b".repeat(64),
        &"a".repeat(64),
    );
    journal.database_file = fixture.memospot_data.join("elsewhere/memos_prod.db");
    write_journal(&fixture, &journal);

    // WHEN resolved THEN drift keeps recovery-required (the
    // retry names both paths) instead of auto-clearing
    let plan = resolve_with_blocked_orphan(&fixture).expect("plan");
    assert_eq!(plan.updater_journal, UpdaterJournalPlan::RecoveryRequired);
}

#[test]
fn backed_up_journal_with_blocked_orphan_aborts_startup() {
    // GIVEN auto-clear conditions AND a blocked orphan: the
    // orphan abort still applies because no recovery is pending
    let fixture = fixture();
    write_journal(
        &fixture,
        &sample_journal(
            &fixture,
            JournalPhase::BackedUp,
            &"b".repeat(64),
            &"a".repeat(64),
        ),
    );

    // WHEN resolved THEN the historical orphan abort fires
    let result = resolve_with_blocked_orphan(&fixture);
    assert!(matches!(
        result,
        Err(StartupError::OrphanedServerUnterminable { .. })
    ));
}
