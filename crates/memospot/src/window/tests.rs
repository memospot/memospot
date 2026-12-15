use super::{Window, canvas_init_script, main_window_position};
use tauri_utils::config::WindowConfig;

fn window_config(label: &str) -> WindowConfig {
    WindowConfig {
        label: label.to_owned(),
        ..Default::default()
    }
}

#[test]
fn main_window_position_finds_labeled_entry_first() {
    // GIVEN a window list with the main entry first
    let windows = vec![
        window_config(Window::Main.as_str()),
        window_config(Window::Settings.as_str()),
    ];

    // WHEN the main position is resolved THEN it points at the labeled entry
    assert_eq!(main_window_position(&windows), Some(0));
}

#[test]
fn main_window_position_finds_labeled_entry_out_of_order() {
    // GIVEN a window list with the main entry after another entry
    let windows = vec![
        window_config(Window::Settings.as_str()),
        window_config(Window::Main.as_str()),
    ];

    // WHEN the main position is resolved THEN ordering never matters
    assert_eq!(main_window_position(&windows), Some(1));
}

#[test]
fn main_window_position_returns_none_without_main_label() {
    // GIVEN a window list with no main entry
    let windows = vec![window_config(Window::Settings.as_str())];

    // WHEN the main position is resolved THEN it reports the missing entry
    assert_eq!(main_window_position(&windows), None);

    // AND an empty list reports the same missing entry
    assert_eq!(main_window_position(&[]), None);
}

#[test]
fn canvas_init_script_replaces_origin_placeholder_once() {
    // GIVEN a Memos URL
    let script = canvas_init_script(Some("https://memos.example.com/path"));

    // WHEN the script is rendered THEN the placeholder is gone
    assert!(!script.contains("__MEMOSPOT_MEMOS_ORIGIN__"));

    // AND the quoted origin appears exactly once
    assert_eq!(script.matches("\"https://memos.example.com\"").count(), 1);
}

#[test]
fn canvas_init_script_fails_closed_on_invalid_url() {
    // GIVEN an invalid URL
    let script = canvas_init_script(Some("not a url"));

    // WHEN rendered THEN the origin is empty and cannot match a page
    assert!(script.contains("const memosOrigin = \"\";"));
}
