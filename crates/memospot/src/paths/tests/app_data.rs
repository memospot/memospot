use super::super::*;
use super::support::*;

#[test]
fn app_data_reports_a_missing_home_directory() {
    // GIVEN an environment without a home directory or other source
    // WHEN resolving the application data directory
    // THEN the failure is reported instead of an empty path
    assert!(matches!(
        resolver(FakePathEnv::default()).app_data("memospot"),
        Err(PathError::HomeUnavailable)
    ));
}

#[test]
fn app_data_returns_fallback_when_nothing_exists() {
    // GIVEN a home directory with no probed paths on disk
    // WHEN resolving
    // THEN the home dot-directory fallback is returned
    assert_eq!(
        resolver(FakePathEnv::with_home("/home/alice"))
            .app_data("memospot")
            .expect("home is available"),
        PathBuf::from("/home/alice/.memospot")
    );
}

#[test]
fn app_data_prefers_existing_xdg_config_path() {
    // GIVEN an XDG config path that exists alongside a missing fallback
    let xdg = std::env::current_dir().expect("test cwd").join("xdg");
    let env = FakePathEnv::with_home("/home/alice")
        .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
        .dir(xdg.join("memospot"));

    // WHEN resolving with the XDG input present
    // THEN the existing XDG path wins over the fallback
    assert_eq!(
        resolver(env)
            .app_data("memospot")
            .expect("home is available"),
        xdg.join("memospot")
    );
}

#[test]
fn app_data_uses_existing_xdg_path_without_a_home_directory() {
    // GIVEN an existing XDG config path and no resolvable home
    let xdg = std::env::current_dir().expect("test cwd").join("xdg");
    let env = FakePathEnv::default()
        .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
        .dir(xdg.join("memospot"));

    // WHEN resolving
    // THEN the XDG source resolves without requiring home
    assert_eq!(
        resolver(env).app_data("memospot").expect("xdg resolves"),
        xdg.join("memospot")
    );
}

#[test]
fn app_data_uses_fallback_when_only_it_exists() {
    // GIVEN a missing XDG path and an existing home fallback
    let xdg = std::env::current_dir().expect("test cwd").join("xdg");
    let env = FakePathEnv::with_home("/home/alice")
        .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
        .dir("/home/alice/.memospot");

    // WHEN resolving with an XDG input that does not exist
    // THEN the fallback is returned
    assert_eq!(
        resolver(env)
            .app_data("memospot")
            .expect("home is available"),
        PathBuf::from("/home/alice/.memospot")
    );
}

#[test]
fn app_data_reports_a_non_directory_at_the_xdg_path() {
    // GIVEN a file, not a directory, where the XDG data directory would be
    let xdg = std::env::current_dir().expect("test cwd").join("xdg");
    let env = FakePathEnv::with_home("/home/alice")
        .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
        .file(xdg.join("memospot"), "not a directory");

    // WHEN resolving
    // THEN the existing non-directory is reported, not silently skipped
    assert!(matches!(
        resolver(env).app_data("memospot"),
        Err(PathError::NotADirectory(path)) if path == xdg.join("memospot")
    ));
}

#[test]
fn app_data_reports_a_non_directory_at_the_windows_path() {
    // GIVEN a file where the Windows application data directory would be
    let env = FakePathEnv::with_home("/home/alice")
        .platform(Platform::Windows)
        .var("LOCALAPPDATA", "/local")
        .file("/local/memospot", "not a directory");

    // WHEN resolving
    // THEN it is reported exactly like an XDG non-directory
    assert!(matches!(
        resolver(env).app_data("memospot"),
        Err(PathError::NotADirectory(path))
            if path.as_path() == Path::new("/local/memospot")
    ));
}

#[test]
fn app_data_resolves_windows_inputs_without_process_env() {
    // GIVEN no probed paths on disk and Windows-style env inputs
    let no_disk = FakePathEnv::with_home("/home/alice").platform(Platform::Windows);

    // WHEN LOCALAPPDATA is present it wins over APPDATA
    // THEN the local path is returned
    assert_eq!(
        resolver(
            no_disk
                .var("LOCALAPPDATA", "/local")
                .var("APPDATA", "/roaming")
        )
        .app_data("memospot")
        .expect("home is available"),
        PathBuf::from("/local/memospot")
    );

    // WHEN only a Roaming APPDATA is present
    // THEN it maps to the sibling Local directory
    assert_eq!(
        resolver(
            FakePathEnv::with_home("/home/alice")
                .platform(Platform::Windows)
                .var("APPDATA", "/foo/Roaming")
        )
        .app_data("memospot")
        .expect("home is available"),
        PathBuf::from("/foo/Local/memospot")
    );

    // WHEN only a plain APPDATA is present
    // THEN the app name is appended directly
    assert_eq!(
        resolver(
            FakePathEnv::with_home("/home/alice")
                .platform(Platform::Windows)
                .var("APPDATA", "/foo/Plain")
        )
        .app_data("memospot")
        .expect("home is available"),
        PathBuf::from("/foo/Plain/memospot")
    );
}

#[test]
fn app_data_ignores_windows_variables_off_windows() {
    // GIVEN APPDATA is exported on a non-Windows host
    let env = FakePathEnv::with_home("/home/alice")
        .platform(Platform::Linux)
        .var("APPDATA", "/foo/Plain");

    // WHEN resolving
    // THEN the Windows-only variable is ignored
    assert_eq!(
        resolver(env)
            .app_data("memospot")
            .expect("home is available"),
        PathBuf::from("/home/alice/.memospot")
    );
}

#[test]
fn app_data_ignores_blank_or_relative_xdg_config_home() {
    // GIVEN invalid XDG values and the probe each would produce if used
    for value in ["", "   ", "relative/config"] {
        let env = FakePathEnv::with_home("/home/alice")
            .var("XDG_CONFIG_HOME", value)
            .dir(PathBuf::from(value).join("memospot"));

        // WHEN resolving
        // THEN the invalid value is ignored and the home fallback is returned
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/home/alice").join(".memospot")
        );
    }
}

#[test]
fn app_data_ignores_blank_windows_variables() {
    // GIVEN blank Windows variables on a Windows platform
    let env = FakePathEnv::with_home("/home/alice")
        .platform(Platform::Windows)
        .var("LOCALAPPDATA", "")
        .var("APPDATA", "   ");

    // WHEN resolving
    // THEN neither blank value becomes a relative path
    assert_eq!(
        resolver(env)
            .app_data("memospot")
            .expect("home is available"),
        PathBuf::from("/home/alice/.memospot")
    );

    // AND a blank LOCALAPPDATA does not shadow a valid APPDATA
    let env = FakePathEnv::with_home("/home/alice")
        .platform(Platform::Windows)
        .var("LOCALAPPDATA", "")
        .var("APPDATA", "/foo/Roaming");
    assert_eq!(
        resolver(env)
            .app_data("memospot")
            .expect("home is available"),
        PathBuf::from("/foo/Local/memospot")
    );
}
