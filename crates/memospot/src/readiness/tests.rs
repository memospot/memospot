use super::*;
use std::sync::atomic::AtomicBool;

#[tokio::test]
async fn budgeted_gate_returns_immediately_when_shutting_down() {
    // GIVEN a gate whose shutdown flag is already set, against an
    // unreachable URL that would otherwise burn the whole budget
    let app = tauri::test::mock_builder()
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .expect("mock app should build");
    let status = ServerStatus::default();
    let url = Url::parse("http://localhost:1/").expect("url");
    let shutting_down = AtomicBool::new(true);

    // WHEN the budgeted gate runs THEN it ends NotReady at the
    // first loop boundary instead of pinging until the deadline
    let result = await_ready_budgeted(
        app.handle(),
        &status,
        &url,
        None,
        std::time::Duration::from_secs(60),
        false,
        &shutting_down,
    )
    .await;
    assert_eq!(result, Err(ReadyError::NotReady));
}

#[test]
fn version_gate_compares_only_when_both_sides_parse() {
    // GIVEN expected tags and reported versions
    // WHEN gated THEN exact parsed equality matches, parsed
    // inequality mismatches, and anything unparseable is
    // presence-only
    assert_eq!(
        version_gate(Some("26.12.0"), "v26.12.0"),
        VersionGate::Match
    );
    assert_eq!(
        version_gate(Some("26.12.0"), "26.11.3"),
        VersionGate::Mismatch
    );
    assert_eq!(
        version_gate(Some("26.12.20-dev.3f0390d"), "26.12.20-dev.3f0390d"),
        VersionGate::Match
    );
    assert_eq!(
        version_gate(Some("26.12.20-dev.3f0390d"), "26.12.20"),
        VersionGate::Mismatch
    );
    assert_eq!(
        version_gate(Some("dev-build"), "26.12.0"),
        VersionGate::PresenceOnly
    );
    assert_eq!(
        version_gate(Some("26.12.0"), "dev-build"),
        VersionGate::PresenceOnly
    );
    assert_eq!(version_gate(None, "26.12.0"), VersionGate::PresenceOnly);
    // Build metadata is stripped by normalization, never a mismatch.
    assert_eq!(
        version_gate(Some("26.12.0"), "26.12.0+meta"),
        VersionGate::Match
    );
}
