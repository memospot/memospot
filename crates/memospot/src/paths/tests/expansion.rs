use super::super::*;
use super::support::*;

#[test]
fn expand_home_uses_injected_home_for_bare_tilde() {
    // GIVEN a fake environment with an injected home directory
    let home = std::env::current_dir().expect("test cwd").join("home");
    let env = FakePathEnv::with_home(&home.to_string_lossy());

    // WHEN expanding a tilde-prefixed path
    // THEN the injected home replaces the tilde
    assert_eq!(
        resolver(env)
            .expand_home("~/bin/memos")
            .expect("home is injected"),
        home.join("bin").join("memos")
    );

    // AND paths without a leading tilde are unchanged
    assert_eq!(
        resolver(FakePathEnv::default()).expand_home("data/~/memos"),
        Ok(PathBuf::from("data").join("~").join("memos"))
    );
}

#[test]
fn expand_home_reports_missing_user_and_missing_home() {
    // GIVEN a fake environment with an injected home
    let home = std::env::current_dir().expect("test cwd").join("home");

    // WHEN expanding a named user's home
    // THEN it fails deliberately instead of reading the user database
    assert_eq!(
        resolver(FakePathEnv::with_home(&home.to_string_lossy())).expand_home("~bob/memos"),
        Err(HomeExpansionError::MissingUser("bob".to_string()))
    );

    // AND expanding a bare tilde without an injected home fails
    assert_eq!(
        resolver(FakePathEnv::default()).expand_home("~/memos"),
        Err(HomeExpansionError::HomeUnavailable)
    );
}

#[test]
fn configured_binary_path_expands_tilde_through_injected_env() {
    // GIVEN a fake environment with an injected home and a padded
    // tilde-prefixed binary path
    let home = std::env::current_dir().expect("test cwd").join("home");
    let env = FakePathEnv::with_home(&home.to_string_lossy());

    // WHEN resolving the configured binary path
    // THEN it expands against the injected home
    assert_eq!(
        resolver(env).configured_binary_path(Some("  ~/bin/memos  ")),
        Some(home.join("bin").join("memos"))
    );

    // AND a named-user path fails without consulting the real environment
    let env = FakePathEnv::with_home(&home.to_string_lossy());
    assert_eq!(
        resolver(env).configured_binary_path(Some("~bob/memos")),
        None
    );
}
