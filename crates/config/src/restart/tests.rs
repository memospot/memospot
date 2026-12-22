use super::*;

#[test]
fn restart_classification_marks_restart_required_settings() {
    // GIVEN the default configuration as baseline.
    let before = Config::default();
    let mut after = before.clone();

    // WHEN nothing changes THEN no restart is required.
    assert!(!before.restart_required(&after));

    // WHEN only live settings change THEN no restart is required.
    after.memospot.window.theme = Some("dark".to_string());
    assert!(!before.restart_required(&after));
    after.memospot.window.locale = Some("es".to_string());
    assert!(!before.restart_required(&after));
    after.memospot.window.reduce_animation = Some(true);
    assert!(!before.restart_required(&after));

    // WHEN only server-updater preferences change THEN no restart
    // is required: they apply live on the updater screen.
    after = before.clone();
    after.memospot.server_updater.source = Some("usememos/memos".to_string());
    after.memospot.server_updater.globs.insert(
        "usememos/memos".to_string(),
        "memos_*_linux_*.tar.gz".to_string(),
    );
    assert!(!before.restart_required(&after));
    // AND a preferences-only save never hot-restarts the server.
    assert!(!Config::server_hot_restart_needed(
        &before, &after, true, true
    ));

    // WHEN server/process settings change THEN a restart is required.
    after.memos.port = Some(9999);
    assert!(before.restart_required(&after));
    // AND remote settings.
    after = before.clone();
    after.memospot.remote.url = Some("https://example.com/".into());
    assert!(before.restart_required(&after));
    // AND environment settings.
    after = before.clone();
    after.memospot.env.enabled = Some(true);
    assert!(before.restart_required(&after));
    // AND updater settings.
    after = before.clone();
    after.memospot.updater.enabled = Some(false);
    assert!(before.restart_required(&after));

    // WHEN startup-only window settings change THEN a restart is required.
    after = before.clone();
    after.memospot.window.maximized = Some(true);
    assert!(before.restart_required(&after));
    // AND menu-bar visibility.
    after = before.clone();
    after.memospot.window.hide_menu_bar = Some(true);
    assert!(before.restart_required(&after));
}

#[test]
fn hot_restart_classification_covers_the_three_tiers() {
    // GIVEN a managed local configuration with no remote URL
    let previous = Config::default();

    // WHEN only live fields change THEN no hot restart is needed,
    // even between local targets
    let mut candidate = previous.clone();
    candidate.memospot.window.theme = Some("dark".to_string());
    assert!(!Config::server_hot_restart_needed(
        &previous, &candidate, true, true
    ));

    // WHEN a server-start field changes between local targets with
    // the remote URL untouched THEN hot restart is needed
    candidate = previous.clone();
    candidate.memos.port = Some(9999);
    assert!(Config::server_hot_restart_needed(
        &previous, &candidate, true, true
    ));
    // AND each other server-start field classifies the same way
    for mutate in [
        |c: &mut Config| c.memos.binary_path = Some("/opt/memos".to_string()),
        |c: &mut Config| c.memos.working_dir = Some("/srv/memos".to_string()),
        |c: &mut Config| c.memos.data = Some("/srv/data".to_string()),
        |c: &mut Config| c.memos.mode = Some("demo".to_string()),
        |c: &mut Config| c.memos.addr = Some("0.0.0.0".to_string()),
        |c: &mut Config| c.memos.env.enabled = Some(true),
    ] {
        let mut changed = previous.clone();
        mutate(&mut changed);
        assert!(Config::server_hot_restart_needed(
            &previous, &changed, true, true
        ));
    }

    // WHEN either side is not local-intended THEN never hot-apply:
    // a remote switch in either direction stays full-restart
    assert!(!Config::server_hot_restart_needed(
        &previous, &candidate, true, false
    ));
    assert!(!Config::server_hot_restart_needed(
        &previous, &candidate, false, true
    ));
    assert!(!Config::server_hot_restart_needed(
        &previous, &candidate, false, false
    ));

    // WHEN the remote URL changes in the same save (even to a value
    // that still resolves locally) THEN never hot-apply
    let mut remote_switch = candidate;
    remote_switch.memospot.remote.url = Some("http://localhost:9999/".to_string());
    assert!(!Config::server_hot_restart_needed(
        &previous,
        &remote_switch,
        true,
        true
    ));

    // WHEN nothing changed THEN no hot restart
    assert!(!Config::server_hot_restart_needed(
        &previous, &previous, true, true
    ));
}

#[test]
fn absorb_hot_restart_fields_moves_only_server_start_fields() {
    // GIVEN a baseline and an applied snapshot diverging in both a
    // hot field and a full-restart field
    let mut baseline = Config::default();
    let mut snapshot = Config::default();
    snapshot.memos.port = Some(6123);
    snapshot.memospot.window.maximized = Some(true);

    // WHEN the hot tier is absorbed THEN only the server-start
    // fields move and the full-restart divergence remains
    baseline.absorb_hot_restart_fields(&snapshot);
    assert_eq!(baseline.memos.port, Some(6123));
    assert_eq!(baseline.memospot.window.maximized, Some(false));
    assert!(baseline.restart_required(&snapshot));
}
