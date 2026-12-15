use super::*;

#[test]
fn normalize_sets_demo_for_demo_mode() {
    // GIVEN demo mode with a stale demo flag.
    let mut memos = Memos {
        mode: Some("demo".to_string()),
        demo: Some(false),
        ..Default::default()
    };

    // WHEN normalized THEN the flag mirrors the mode.
    memos.normalize();

    // THEN demo is enabled.
    assert_eq!(memos.demo, Some(true));
}

#[test]
fn normalize_disables_demo_for_non_demo_modes() {
    // GIVEN prod mode with a stale demo flag.
    let mut memos = Memos {
        mode: Some("prod".to_string()),
        demo: Some(true),
        ..Default::default()
    };

    // WHEN normalized THEN the flag mirrors the mode.
    memos.normalize();

    // THEN demo is disabled.
    assert_eq!(memos.demo, Some(false));
}

#[test]
fn normalize_defaults_unknown_mode_to_prod() {
    // GIVEN an unknown mode with demo enabled.
    let mut memos = Memos {
        mode: Some("staging".to_string()),
        demo: Some(true),
        ..Default::default()
    };

    // WHEN normalized THEN the mode falls back to prod.
    memos.normalize();

    // THEN the mode is prod and demo is disabled.
    assert_eq!(memos.mode, Some("prod".to_string()));
    assert_eq!(memos.demo, Some(false));
}
