use super::support::*;

#[test]
fn resolve_user_path_trims_and_resolves_against_injected_env() {
    // GIVEN a fake environment with an injected home and working directory
    let home = std::env::current_dir().expect("test cwd").join("home");
    let cwd = std::env::current_dir().expect("test cwd").join("work");

    // WHEN resolving a padded tilde path with redundant segments
    // THEN it expands the tilde, absolutizes, and cleans the path
    let env = FakePathEnv::with_home(&home.to_string_lossy()).cwd(cwd.clone());
    assert_eq!(
        resolver(env).resolve_user_path(Some("  ~/bin/../memos  "), "test path"),
        Some(home.join("memos"))
    );

    // AND a relative path resolves against the injected working directory
    let env = FakePathEnv::with_home(&home.to_string_lossy()).cwd(cwd.clone());
    assert_eq!(
        resolver(env).resolve_user_path(Some(" tools/memos "), "test path"),
        Some(cwd.join("tools").join("memos"))
    );
}

#[test]
fn resolve_user_path_returns_none_for_absent_or_blank_values() {
    // GIVEN a resolver whose environment has a home directory
    let path_resolver = resolver(FakePathEnv::with_home("/home/alice"));

    // WHEN the configured value is absent or blank
    // THEN nothing is resolved
    assert_eq!(path_resolver.resolve_user_path(None, "test path"), None);
    assert_eq!(
        path_resolver.resolve_user_path(Some("   "), "test path"),
        None
    );
}

#[test]
fn resolve_user_path_returns_none_when_expansion_fails() {
    // GIVEN a fake environment with an injected home
    let home = std::env::current_dir().expect("test cwd").join("home");

    // WHEN a named user cannot be expanded
    // THEN resolution fails without consulting the real environment
    assert_eq!(
        resolver(FakePathEnv::with_home(&home.to_string_lossy()))
            .resolve_user_path(Some("~bob/memos"), "test path"),
        None
    );

    // AND a bare tilde fails when the environment has no home
    assert_eq!(
        resolver(FakePathEnv::default()).resolve_user_path(Some("~/memos"), "test path"),
        None
    );
}

#[test]
fn resolve_user_path_returns_none_when_absolutization_fails() {
    // GIVEN a fake environment without a working directory
    // WHEN a relative path is resolved
    // THEN absolutization fails and nothing is returned
    assert_eq!(
        resolver(FakePathEnv::with_home("/home/alice"))
            .resolve_user_path(Some("relative/memos"), "test path"),
        None
    );
}
