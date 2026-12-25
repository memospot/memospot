use crate::*;

#[cfg(not(target_os = "windows"))]
use {super::Error, super::getent, super::getent_current};

#[cfg(not(target_os = "windows"))]
#[test]
fn test_expand_none_fallback_uses_current_user_entry() {
    // GIVEN no injected home directory
    // WHEN `~` expands THEN it falls back to the current
    // user-database entry (or its error when the uid has no entry).
    // The supplied-home path is covered through the public trait
    // by the child-process test below; this branch is not
    // deterministically reachable that way because the home crate
    // itself falls back to the passwd entry.
    match getent_current() {
        Ok(current_home) => {
            assert_eq!(expand_tilde(Path::new("~"), None).unwrap(), current_home)
        }
        Err(_) => assert!(matches!(
            expand_tilde(Path::new("~"), None),
            Err(Error::CurrentUserDoesNotExist(_))
        )),
    }
}

#[test]
fn test_expand_nonexpansion() {
    // GIVEN a path without a tilde prefix
    // WHEN it expands THEN it is returned as-is
    #[cfg(not(target_os = "windows"))]
    assert_eq!(
        "/etc/some.conf".expand_home().unwrap(),
        PathBuf::from("/etc/some.conf")
    );

    #[cfg(target_os = "windows")]
    assert_eq!(
        r"C:\Windows\explorer.exe".expand_home().unwrap(),
        PathBuf::from(r"C:\Windows\explorer.exe")
    );
}

#[cfg(not(target_os = "windows"))]
#[test]
fn test_root() {
    // GIVEN the `root` user in the user database
    #[cfg(target_os = "macos")]
    const ROOT_DIR: &str = "/var/root";

    #[cfg(target_os = "linux")]
    const ROOT_DIR: &str = "/root";

    // WHEN `~root` expands THEN it resolves to root's home directory
    assert_eq!(getent("root").unwrap(), PathBuf::from(ROOT_DIR));
    assert_eq!("~root".expand_home().unwrap(), PathBuf::from(ROOT_DIR));
}

#[test]
fn expand_home_uses_environment_home_in_child_process() {
    // GIVEN HOME/USERPROFILE supplied to a child process
    // WHEN the child expands through the public trait
    // THEN `~` resolves against that environment home
    #[cfg(target_os = "windows")]
    let home = r"C:\Users\child fixture";
    #[cfg(not(target_os = "windows"))]
    let home = "/home/child fixture";

    let output = std::process::Command::new(std::env::current_exe().expect("current exe"))
        .arg("expand_home_child_asserts_environment_home")
        .env("HOMEDIR_TEST_CHILD", "1")
        .env("HOME", home)
        .env("USERPROFILE", home)
        .output()
        .expect("child test process should run");

    assert!(
        output.status.success(),
        "child expand_home failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn expand_home_child_asserts_environment_home() {
    // GIVEN this process was spawned with HOME/USERPROFILE set
    if std::env::var_os("HOMEDIR_TEST_CHILD").is_none() {
        return;
    }

    // WHEN the public trait expands `~` THEN it resolves against
    // the environment home the parent process supplied
    let home = std::env::var_os("HOME").expect("child HOME should be set");
    assert_eq!(Path::new("~").expand_home().unwrap(), PathBuf::from(&home));
    let expected = PathBuf::from(&home).join(".vimrc");
    assert_eq!(Path::new("~/.vimrc").expand_home().unwrap(), expected);
}

#[cfg(not(target_os = "windows"))]
#[test]
fn test_missing() {
    // GIVEN a user that does not exist in the database
    // WHEN looked up THEN a MissingEntry error is returned
    assert!(matches!(
        getent("_foobar_").unwrap_err(),
        Error::MissingEntry(_)
    ));
}
