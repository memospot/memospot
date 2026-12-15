use super::super::*;
use super::support::*;

#[test]
fn downloads_reports_a_missing_home_directory() {
    // GIVEN an environment without a home directory or other source
    // WHEN resolving Downloads
    // THEN the failure is reported instead of a relative path
    assert!(matches!(
        resolver(FakePathEnv::default()).downloads(),
        Err(PathError::HomeUnavailable)
    ));
}

#[test]
fn downloads_falls_back_to_home_downloads() {
    // GIVEN an environment with only a home directory
    // WHEN resolving Downloads
    // THEN the home Downloads directory is returned
    assert_eq!(
        resolver(FakePathEnv::with_home("/home/alice"))
            .downloads()
            .expect("home is available"),
        PathBuf::from("/home/alice/Downloads")
    );
}

#[test]
fn linux_downloads_uses_injected_config_home_and_contents() {
    // GIVEN an injected XDG_CONFIG_HOME pointing at a user-dirs file
    let config_home = std::env::current_dir().expect("test cwd").join("config");
    let env = FakePathEnv::with_home("/home/alice")
        .platform(Platform::Linux)
        .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
        .file(
            config_home.join("user-dirs.dirs"),
            "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n",
        );

    // WHEN resolving Downloads through the resolver
    // THEN the path is read from the injected file and expanded
    assert_eq!(
        resolver(env).downloads().expect("home is available"),
        PathBuf::from("/home/alice").join("Downloads")
    );
}

#[test]
fn linux_downloads_uses_absolute_entry_without_a_home_directory() {
    // GIVEN an absolute XDG_DOWNLOAD_DIR and no resolvable home
    let base = std::env::current_dir().expect("test cwd");
    let config_home = base.join("config");
    let downloads = base.join("shared");
    let contents = format!("XDG_DOWNLOAD_DIR={}\n", downloads.display());
    let env = FakePathEnv::default()
        .platform(Platform::Linux)
        .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
        .file(config_home.join("user-dirs.dirs"), &contents);

    // WHEN resolving Downloads
    // THEN the absolute entry resolves without requiring home
    assert_eq!(
        resolver(env).downloads().expect("absolute entry resolves"),
        downloads
    );
}

#[test]
fn linux_downloads_falls_back_for_blank_or_missing_inputs() {
    // GIVEN a home directory with no readable user-dirs file
    // WHEN the config home is blank or relative
    // THEN it is ignored in favor of the default
    for config_home in ["   ", "relative/config"] {
        assert_eq!(
            resolver(
                FakePathEnv::with_home("/home/alice")
                    .platform(Platform::Linux)
                    .var("XDG_CONFIG_HOME", config_home)
            )
            .downloads()
            .expect("home is available"),
            PathBuf::from("/home/alice/Downloads")
        );
    }

    // WHEN the user-dirs file cannot be read
    // THEN the default Downloads directory is returned
    let config_home = std::env::current_dir().expect("test cwd").join("config");
    assert_eq!(
        resolver(
            FakePathEnv::with_home("/home/alice")
                .platform(Platform::Linux)
                .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
        )
        .downloads()
        .expect("home is available"),
        PathBuf::from("/home/alice").join("Downloads")
    );
}

#[test]
fn windows_downloads_prefers_registry_expanded_with_environment() {
    // GIVEN the Downloads known folder under User Shell Folders
    let env = FakePathEnv::with_home(r"C:\Users\alice")
        .platform(Platform::Windows)
        .registry(
            USER_SHELL_FOLDERS,
            DOWNLOADS_GUID,
            r"%USERPROFILE%\Downloads",
        )
        .var("USERPROFILE", r"C:\Users\alice");

    // WHEN resolving Downloads through the resolver
    // THEN the registry value is expanded through the environment
    assert_eq!(
        resolver(env).downloads().expect("home is available"),
        PathBuf::from(r"C:\Users\alice\Downloads")
    );
}

#[test]
fn windows_downloads_falls_back_through_shell_folders_and_profile() {
    // GIVEN only the plain Shell Folders value
    let env = FakePathEnv::with_home(r"C:\Users\alice")
        .platform(Platform::Windows)
        .registry(SHELL_FOLDERS, DOWNLOADS_GUID, r"D:\Downloads");
    // WHEN resolving THEN the registry value is used verbatim
    assert_eq!(
        resolver(env).downloads().expect("registry resolves"),
        PathBuf::from(r"D:\Downloads")
    );

    // GIVEN no registry values and a user profile
    let env = FakePathEnv::with_home(r"C:\Users\alice")
        .platform(Platform::Windows)
        .var("USERPROFILE", r"C:\Users\alice");
    // WHEN resolving THEN the profile Downloads directory is used
    assert_eq!(
        resolver(env).downloads().expect("profile resolves"),
        PathBuf::from(r"C:\Users\alice").join("Downloads")
    );

    // GIVEN nothing at all
    let env = FakePathEnv::with_home(r"C:\Users\alice").platform(Platform::Windows);
    // WHEN resolving THEN the home Downloads directory is used
    assert_eq!(
        resolver(env).downloads().expect("home is available"),
        PathBuf::from(r"C:\Users\alice").join("Downloads")
    );
}

#[test]
fn windows_downloads_uses_registry_without_a_home_directory() {
    // GIVEN a registry Downloads value and no resolvable home
    let env = FakePathEnv::default().platform(Platform::Windows).registry(
        SHELL_FOLDERS,
        DOWNLOADS_GUID,
        r"D:\Downloads",
    );

    // WHEN resolving Downloads
    // THEN the registry source resolves without requiring home
    assert_eq!(
        resolver(env).downloads().expect("registry resolves"),
        PathBuf::from(r"D:\Downloads")
    );
}

#[test]
fn user_dirs_download_resolves_home_relative_and_absolute_entries() {
    // GIVEN user-dirs contents with home-relative and absolute entries
    let home = Path::new("/home/alice");
    // WHEN resolving each entry
    // THEN each maps to the expected absolute path
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n", home),
        Some(PathBuf::from("/home/alice/Downloads"))
    );
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=${HOME}/dl\n", home),
        Some(PathBuf::from("/home/alice/dl"))
    );
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=/srv/shared\n", home),
        Some(PathBuf::from("/srv/shared"))
    );
    assert_eq!(
        resolve_downloads_from_user_dirs(
            "# comment\nXDG_DOCUMENTS_DIR=\"$HOME/Documents\"\nXDG_DOWNLOAD_DIR=\"$HOME/data/downloads\"\n",
            home
        ),
        Some(PathBuf::from("/home/alice/data/downloads"))
    );
}

#[test]
fn user_dirs_download_returns_none_when_missing_or_empty() {
    // GIVEN user-dirs contents without a usable download entry
    let home = Path::new("/home/alice");
    // WHEN resolving entries that are missing or empty
    // THEN none is returned so the caller falls back
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\n", home),
        None
    );
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=\"\"\n", home),
        None
    );

    // GIVEN entries with surrounding whitespace or a bare home reference
    // WHEN resolving them
    // THEN they expand against the injected home
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR = \"$HOME/Downloads\"\n", home),
        Some(PathBuf::from("/home/alice/Downloads"))
    );
    assert_eq!(
        resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=$HOME\n", home),
        Some(PathBuf::from("/home/alice"))
    );
}

#[test]
fn windows_env_expansion_replaces_known_variables() {
    // GIVEN a lookup with known Windows variables
    // WHEN expanding paths that reference them
    // THEN the placeholders are replaced
    let expanded = expand_windows_env(r"%USERPROFILE%\Downloads", |name| {
        (name == "USERPROFILE").then(|| r"C:\Users\alice".to_string())
    });
    assert_eq!(expanded.as_deref(), Some(r"C:\Users\alice\Downloads"));

    let expanded = expand_windows_env(r"%A%\%B%", |name| match name {
        "A" => Some("a".to_string()),
        "B" => Some("b".to_string()),
        _ => None,
    });
    assert_eq!(expanded.as_deref(), Some(r"a\b"));
}

#[test]
fn windows_env_expansion_fails_on_unknown_variables() {
    // GIVEN a lookup missing one referenced variable
    // WHEN expanding a path that needs it
    // THEN expansion fails so the caller tries the next candidate
    let expanded =
        expand_windows_env(r"%A%-%B%", |name| (name == "A").then(|| "a".to_string()));
    assert_eq!(expanded, None);
}
