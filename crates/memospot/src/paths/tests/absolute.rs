use super::super::*;
use super::support::*;

#[test]
fn absolute_resolves_relative_paths_against_the_injected_cwd() {
    // GIVEN a working directory
    let cwd = std::env::current_dir().expect("test cwd");
    let env = FakePathEnv::with_home("/home/alice").cwd(cwd.clone());

    // WHEN resolving a relative path with redundant segments
    // THEN it is joined and cleaned
    assert_eq!(
        resolver(env)
            .absolute("data/../memos/./file.txt")
            .expect("cwd is available"),
        cwd.join("memos").join("file.txt")
    );
}

#[test]
fn absolute_cleans_absolute_paths_without_a_cwd() {
    // GIVEN no working directory and a host-absolute input
    let base = std::env::current_dir().expect("test cwd");
    let input = base.join("data").join("..").join("memos");

    // WHEN resolving
    // THEN the path is cleaned without consulting the cwd
    assert_eq!(
        resolver(FakePathEnv::with_home("/home/alice"))
            .absolute(input)
            .expect("absolute path needs no cwd"),
        base.join("memos")
    );
}

#[test]
fn absolute_uses_adapter_drive_relative_resolution() {
    // GIVEN an adapter that can place a drive-relative path
    let placed = std::env::current_dir().expect("test cwd").join("foo");
    let env = FakePathEnv::with_home("/home/alice")
        .cwd("/work/app")
        .drive_relative(r"C:foo", placed.clone());

    // WHEN resolving that path
    // THEN the adapter's absolute result is used instead of joining the cwd
    assert_eq!(
        resolver(env).absolute(r"C:foo").expect("adapter resolves"),
        placed
    );
}

#[cfg(target_os = "windows")]
#[test]
fn system_adapter_places_only_drive_relative_paths() {
    // GIVEN the real adapter on Windows
    let env = SystemPathEnv;

    // WHEN a path carries a drive prefix without a root
    // THEN it is placed absolutely
    let placed = env
        .resolve_drive_relative(Path::new(r"C:foo"))
        .expect("drive-relative path resolves");
    assert!(placed.is_absolute());

    // AND plain relative or rooted paths are left to the resolver
    assert_eq!(env.resolve_drive_relative(Path::new("foo")), None);
    assert_eq!(env.resolve_drive_relative(Path::new(r"\foo")), None);
}

#[test]
fn absolute_reports_a_missing_working_directory() {
    // GIVEN no working directory
    // WHEN resolving a relative path
    // THEN the failure is reported
    assert!(matches!(
        resolver(FakePathEnv::with_home("/home/alice")).absolute("relative"),
        Err(PathError::CurrentDir)
    ));
}
