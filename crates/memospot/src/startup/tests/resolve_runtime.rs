use super::super::*;
use super::support::*;
use crate::startup::{ResolveRuntimeError, purge_demo_databases, resolve_runtime};

#[test]
fn resolve_runtime_builds_the_managed_snapshot_from_the_effective_config() {
    // GIVEN an effective snapshot whose port is already the probed port
    let fixture = fixture();
    let config = config_with_port(5240);

    // WHEN runtime resolution runs
    let runtime = resolve_runtime(
        &config,
        &fixture.memospot_data,
        &fixture.memospot_cwd,
        "1.2.3",
        false,
    )
    .expect("runtime resolves");

    // THEN the snapshot carries that port, the managed localhost
    // target, the searched binary, and the default user agent
    assert_eq!(runtime.memos.port, Some(5240));
    assert_eq!(
        runtime.active_server.target,
        ServerTarget::Managed {
            url: "http://localhost:5240/".into()
        }
    );
    assert_eq!(runtime.paths.memos_bin, fixture.memos_bin);
    assert_eq!(
        runtime.paths.memos_db_file,
        fixture.memospot_data.join("memos_prod.db")
    );
    assert_eq!(runtime.active_server.user_agent, USER_AGENT);
}

#[test]
fn resolve_runtime_keeps_the_snapshot_port_under_debug_parity() {
    // GIVEN a debug build and an effective snapshot already carrying
    // the probed debug port
    let fixture = fixture();
    let config = config_with_port(5231);

    // WHEN runtime resolution runs with debug parity
    let runtime = resolve_runtime(
        &config,
        &fixture.memospot_data,
        &fixture.memospot_cwd,
        "1.2.3",
        true,
    )
    .expect("runtime resolves");

    // THEN mode/demo follow debug parity but the authoritative
    // snapshot port is not bumped a second time. (Debug parity only
    // compiles its overrides into debug/test builds; both are active
    // here.)
    assert_eq!(runtime.memos.port, Some(5231));
    assert_eq!(runtime.memos.mode.as_deref(), Some("demo"));
    assert_eq!(runtime.memos.demo, Some(true));
}

#[test]
fn resolve_runtime_rejects_an_unusable_custom_data_directory() {
    // GIVEN a configured custom data directory that does not exist
    let fixture = fixture();
    let mut config = config_with_port(5230);
    let custom = fixture.dir.path().join("custom-missing");
    config.memos.data = Some(custom.to_string_lossy().to_string());

    // WHEN runtime resolution runs THEN it returns the typed error
    let error = resolve_runtime(
        &config,
        &fixture.memospot_data,
        &fixture.memospot_cwd,
        "1.2.3",
        false,
    )
    .expect_err("resolution must fail");

    assert_eq!(
        error,
        ResolveRuntimeError::CustomMemosDataDirectory { path: custom }
    );
}

#[test]
fn resolve_runtime_defers_the_demo_purge_to_its_caller() {
    // GIVEN a demo-mode snapshot and an existing demo database file
    let fixture = fixture();
    fs::create_dir_all(&fixture.memospot_data).expect("data dir");
    let mut config = config_with_port(5230);
    config.memos.mode = Some("demo".to_string());
    config.memos.demo = Some(true);
    let demo_db = fixture.memospot_data.join("memos_demo.db");
    fs::write(&demo_db, b"stale demo data").expect("demo db fixture");

    // WHEN runtime resolution runs THEN the file survives: purge is
    // the caller's deferred step, not resolution's
    let runtime = resolve_runtime(
        &config,
        &fixture.memospot_data,
        &fixture.memospot_cwd,
        "1.2.3",
        false,
    )
    .expect("runtime resolves");
    assert!(demo_db.exists());
    assert_eq!(runtime.paths.memos_db_file, demo_db);

    // WHEN the caller runs the deferred purge THEN the file is gone
    purge_demo_databases(&runtime.memos, &runtime.paths.memos_data).expect("purge succeeds");
    assert!(!demo_db.exists());
}
