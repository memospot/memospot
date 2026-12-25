use super::support::*;
use crate::event::{
    WindowCloseAction, WindowEventKind, dispatch_window_event, window_close_action,
};
use crate::window::Window;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn destroyed_window_forgets_only_its_paste_token() {
    // GIVEN paste tokens for the main window and a clone WHEN a
    // window is destroyed THEN only its token is forgotten.
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let clone_label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
    state.paste.store_token("main", "main-nonce".to_string(), 1);
    state
        .paste
        .store_token(clone_label, "clone-nonce".to_string(), 2);
    let effects = RecordingEffects::default();

    dispatch_window_event(&state, &effects, clone_label, &WindowEventKind::Destroyed);

    assert_eq!(state.paste.token_for(clone_label), None);
    assert_eq!(
        state.paste.token_for("main"),
        Some(("main-nonce".to_string(), 1))
    );

    dispatch_window_event(&state, &effects, "main", &WindowEventKind::Destroyed);
    assert_eq!(state.paste.token_for("main"), None);
}

#[test]
fn main_window_geometry_and_close_events_route_by_label() {
    // GIVEN window events on main, settings, and clone labels
    // WHEN they are dispatched THEN geometry persists and other
    // windows close only for the main window.
    let clone_label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
    let cases: [(&str, WindowEventKind, Option<&str>); 8] = [
        (
            "main",
            WindowEventKind::Resized,
            Some("persist_main_window_state"),
        ),
        (
            "main",
            WindowEventKind::Moved,
            Some("persist_main_window_state"),
        ),
        ("settings", WindowEventKind::Resized, None),
        (clone_label, WindowEventKind::Moved, None),
        ("main", WindowEventKind::Other, None),
        (
            "main",
            WindowEventKind::CloseRequested,
            Some("close_other_windows"),
        ),
        ("settings", WindowEventKind::CloseRequested, None),
        (clone_label, WindowEventKind::CloseRequested, None),
    ];
    for (label, event, expected) in cases {
        let dir = TempDir::new().expect("tempdir");
        let state = event_state(&dir);
        let effects = RecordingEffects::default();

        dispatch_window_event(&state, &effects, label, &event);

        match expected {
            Some(entry) => {
                assert_eq!(effects.journal_count(entry), 1);
                // The sibling main-window effect must not also run.
                assert_eq!(
                    effects.journal_count("persist_main_window_state"),
                    usize::from(entry == "persist_main_window_state")
                );
                assert_eq!(
                    effects.journal_count("close_other_windows"),
                    usize::from(entry == "close_other_windows")
                );
            }
            // Non-main geometry/close events must not persist or
            // close anything on the main window's behalf.
            None => {
                assert_eq!(effects.journal_count("persist_main_window_state"), 0);
                assert_eq!(effects.journal_count("close_other_windows"), 0);
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_file_drop_forwards_before_label_classification() {
    // GIVEN a file drop on a clone window WHEN it is dispatched
    // THEN the drop forwards to that window's page even though
    // clone labels need no further handling.
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let effects = RecordingEffects::default();
    let label = "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f";
    let event = WindowEventKind::DragDrop(vec![
        PathBuf::from("/tmp/cat.png"),
        PathBuf::from("/tmp/notes.md"),
    ]);

    dispatch_window_event(&state, &effects, label, &event);

    assert_eq!(
        effects.journal_count(&format!("forward_drop:{label}:/tmp/cat.png,/tmp/notes.md")),
        1
    );
    assert_eq!(effects.journal_count("persist_main_window_state"), 0);
    assert_eq!(effects.journal_count("close_other_windows"), 0);
}

#[test]
fn only_the_server_updater_and_backup_manager_windows_hide_on_close() {
    // GIVEN every window label WHEN the close policy is asked
    // THEN only the updater and backup-manager windows hide
    // instead of closing
    assert_eq!(
        window_close_action(Window::ServerUpdater.as_str()),
        WindowCloseAction::Hide
    );
    assert_eq!(
        window_close_action(Window::BackupManager.as_str()),
        WindowCloseAction::Hide
    );
    for label in [
        Window::Main.as_str(),
        Window::Settings.as_str(),
        "clone-uuid",
    ] {
        assert_eq!(window_close_action(label), WindowCloseAction::Normal);
    }
}
