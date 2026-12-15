use std::fs;

use super::*;

#[test]
fn generated_polyfill_handles_numpad_commands_without_unhandled_rejections() {
    let out_dir = tempfile::tempdir().unwrap();
    let bindings = [ShortcutBinding::new(
        "ZOOM_OUT",
        "zoom_out",
        "CmdOrCtrl+-",
        &["NumpadSubtract"],
    )];

    generate_shortcut_artifacts(out_dir.path(), &bindings);

    let polyfill = fs::read_to_string(out_dir.path().join("shortcut_polyfill.js")).unwrap();
    assert!(polyfill.contains("case \"NumpadSubtract\":"));
    assert!(polyfill.contains("window.__TAURI__.event.emit(\"memospot-shortcut\", cmd).catch"));
}
