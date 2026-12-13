use super::support::*;
use crate::event::dispatch_shortcut;
use tempfile::TempDir;

#[test]
fn shortcut_zoom_steps_clamps_and_resets() {
    // GIVEN a remembered zoom level
    // WHEN a zoom shortcut payload is dispatched
    // THEN the level steps by 0.1, clamps to [0.2, 5.0], or resets
    // to 1.0, and the applied level matches the remembered level.
    let cases = [
        ("\"zoom_in\"", 1.0, 1.1, "set_zoom:1.1"),
        ("\"zoom_out\"", 1.0, 0.9, "set_zoom:0.9"),
        ("\"zoom_in\"", 5.0, 5.0, "set_zoom:5"),
        ("\"zoom_in\"", 4.95, 5.0, "set_zoom:5"),
        ("\"zoom_out\"", 0.2, 0.2, "set_zoom:0.2"),
        ("\"zoom_out\"", 0.25, 0.2, "set_zoom:0.2"),
        ("\"reset_zoom\"", 2.5, 1.0, "set_zoom:1"),
    ];
    for (payload, start, expected_level, expected_entry) in cases {
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        set_initial_zoom(&state, start);
        let effects = RecordingEffects::default();

        dispatch_shortcut(&state, &effects, payload);

        assert_eq!(effects.journal(), vec![expected_entry.to_string()]);
        assert_eq!(zoom_level(&state), expected_level);
    }
}

#[test]
fn shortcut_payloads_dispatch_their_actions() {
    // GIVEN shortcut payloads WHEN they are dispatched
    // THEN each known command performs its action and unknown or
    // malformed payloads perform nothing.
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let effects = RecordingEffects::default();
    dispatch_shortcut(&state, &effects, "\"open_settings\"");
    assert_eq!(effects.journal(), vec!["open_settings".to_string()]);

    for payload in ["\"bogus\"", "not json", "123", ""] {
        let effects = RecordingEffects::default();
        dispatch_shortcut(&state, &effects, payload);
        assert_eq!(effects.journal(), Vec::<String>::new());
        assert_eq!(zoom_level(&state), 1.0);
    }
}
