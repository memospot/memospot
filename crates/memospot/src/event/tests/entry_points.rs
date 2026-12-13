use super::support::*;
use crate::menu::MainMenu;
use tauri::test::{mock_builder, mock_context, noop_assets};
use tauri::{RunEvent, WebviewWindowBuilder};
use tempfile::TempDir;

#[test]
fn tauri_zoom_paths_apply_through_mock_runtime() {
    // GIVEN a mock app with main and clone windows WHEN the
    // production zoom entry points run THEN the remembered level
    // follows each step and reset.
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let app = mock_builder()
        .manage(state.clone())
        .build(mock_context(noop_assets()))
        .expect("mock app should build");
    let _main_window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("mock main window should build");
    let _clone_window = WebviewWindowBuilder::new(
        &app,
        "3f0c9a2e-7b1d-4c8a-9e2f-1a2b3c4d5e6f",
        Default::default(),
    )
    .build()
    .expect("mock clone window should build");

    crate::event::zoom_by(app.handle(), crate::event::ZOOM_STEP);
    assert_eq!(zoom_level(&state), 1.1);

    crate::event::handle_shortcut_event(app.handle(), "\"zoom_out\"");
    assert_eq!(zoom_level(&state), 1.0);

    crate::event::handle_shortcut_event(app.handle(), "\"zoom_in\"");
    crate::event::reset_zoom(app.handle());
    assert_eq!(zoom_level(&state), 1.0);
}

#[test]
fn tauri_run_events_apply_through_mock_runtime() {
    // GIVEN a mock app with a main window WHEN a menu zoom event
    // arrives through the run-event entry THEN zoom steps.
    // Window run events cannot join this test: Tauri's
    // non-exhaustive struct variant cannot be constructed outside
    // the tauri crate, so window routing is covered at the
    // dispatch seam instead.
    let dir = TempDir::new().expect("tempdir");
    let state = event_state(&dir);
    let app = mock_builder()
        .manage(state.clone())
        .build(mock_context(noop_assets()))
        .expect("mock app should build");
    let _main_window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("mock main window should build");

    crate::event::handle_run_events(
        app.handle(),
        RunEvent::MenuEvent(tauri::menu::MenuEvent {
            id: MainMenu::ViewZoomIn.id(),
        }),
    );
    assert_eq!(zoom_level(&state), 1.1);
}
