use super::*;

#[test]
fn build_path_list_combines_injected_prefixes_and_legacy_constants() {
    // GIVEN explicitly supplied prefixes containing the resolved data directory
    let injected = vec!["/home/alice/.config/memospot/".to_string()];

    // WHEN building the path list from those prefixes
    let paths = build_path_list(&injected);

    // THEN the injected prefix is present
    assert!(paths.contains(&"/home/alice/.config/memospot/".to_string()));
    // AND legacy constants are preserved
    assert!(paths.contains(&"/var/opt/memos/".to_string()));
}

#[test]
fn strip_known_prefix_relativizes_xdg_style_absolute_path() {
    // GIVEN a path list with an XDG-style data directory
    let paths = vec!["/home/alice/.config/memospot/".to_string()];
    // AND an absolute resource path written under that directory
    let absolute = "/home/alice/.config/memospot/assets/2024/05/image.png";

    // WHEN stripping known prefixes
    let stripped = strip_known_prefix(absolute, &paths);

    // THEN the result is a relative assets path
    assert_eq!(stripped, "assets/2024/05/image.png");
}

#[test]
fn strip_known_prefix_normalizes_windows_separators_and_leading_slash() {
    // GIVEN a path list with a Windows data directory
    let paths = vec!["C:\\Users\\alice\\AppData\\Local\\memospot\\".to_string()];
    // AND an absolute resource path under it
    let absolute = "C:\\Users\\alice\\AppData\\Local\\memospot\\assets\\2024\\05\\image.png";

    // WHEN stripping known prefixes
    let stripped = strip_known_prefix(absolute, &paths);

    // THEN separators are normalized and the path is relative
    assert_eq!(stripped, "assets/2024/05/image.png");
}
