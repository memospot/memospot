use super::*;
use std::path::Path;
use support::{FakeEnv, resolver};
use tempfile::TempDir;

mod support;

fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("executable permissions");
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[test]
fn memos_data_selects_default_for_blank_dot_or_unresolved_values() {
    // GIVEN a Memospot data directory and an environment that cannot resolve a
    // named user
    let default = PathBuf::from("/memospot/data");
    let paths = UserPaths::new(default.clone(), resolver(FakeEnv::with_home("/home/alice")));

    // WHEN the configured value is absent, blank, a dot, or unresolvable
    // THEN each case selects the default Memospot data directory
    for configured in [
        None,
        Some(""),
        Some("   "),
        Some("."),
        Some(" ~missing/memos "),
    ] {
        assert_eq!(
            paths.memos_data(configured),
            MemosDataOutcome::Default(default.clone())
        );
    }
}

#[test]
fn memos_data_requires_an_existing_directory_for_resolved_values() {
    // GIVEN a temp directory containing one directory, one file, and one
    // missing path
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let existing = root.join("notes");
    std::fs::create_dir(&existing).expect("notes dir");
    let file = root.join("file");
    std::fs::write(&file, b"file").expect("file");
    let missing = root.join("missing");
    let paths = UserPaths::new(
        root.join("data"),
        resolver(FakeEnv::with_home(root.clone()).cwd(root)),
    );

    // WHEN configured values resolve to an existing directory, a file, or a
    // missing path
    // THEN only the existing directory resolves and the others are invalid
    assert_eq!(
        paths.memos_data(Some(" ~/notes ")),
        MemosDataOutcome::Resolved(existing)
    );
    let file_value = file.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_data(Some(&file_value)),
        MemosDataOutcome::Invalid(file)
    );
    let missing_value = missing.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_data(Some(&missing_value)),
        MemosDataOutcome::Invalid(missing)
    );
}

#[test]
fn memos_binary_separates_unset_unresolved_unusable_and_resolved() {
    // GIVEN a temp directory with one executable file, one directory, and one
    // missing path
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let binary = root.join("memos");
    std::fs::write(&binary, b"binary").expect("binary");
    make_executable(&binary);
    let directory = root.join("not-a-binary");
    std::fs::create_dir(&directory).expect("binary directory");
    let missing = root.join("missing-memos");
    let paths = UserPaths::new(
        root.join("data"),
        resolver(FakeEnv::with_home(root.clone()).cwd(root)),
    );

    // WHEN the configured value is blank, unresolved, unusable, or a usable
    // executable file
    // THEN the outcome preserves the distinct cases
    assert_eq!(paths.memos_binary(None), MemosBinaryOutcome::Unset);
    assert_eq!(paths.memos_binary(Some("   ")), MemosBinaryOutcome::Unset);
    assert_eq!(
        paths.memos_binary(Some(" ~missing/memos ")),
        MemosBinaryOutcome::Unresolved("~missing/memos".to_string())
    );
    let directory_value = directory.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_binary(Some(&directory_value)),
        MemosBinaryOutcome::Unusable(directory)
    );
    let missing_value = missing.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_binary(Some(&missing_value)),
        MemosBinaryOutcome::Unusable(missing)
    );
    assert_eq!(
        paths.memos_binary(Some(" ~/memos ")),
        MemosBinaryOutcome::Resolved(binary)
    );
}

#[cfg(unix)]
#[test]
fn memos_binary_rejects_a_non_executable_file() {
    use std::os::unix::fs::PermissionsExt;

    // GIVEN a resolved file without executable permission bits
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let binary = root.join("memos");
    std::fs::write(&binary, b"binary").expect("binary");
    let mut permissions = std::fs::metadata(&binary).expect("metadata").permissions();
    permissions.set_mode(0o644);
    std::fs::set_permissions(&binary, permissions).expect("permissions");
    let paths = UserPaths::new(
        root.join("data"),
        resolver(FakeEnv::with_home(root.clone()).cwd(root)),
    );

    // WHEN the configured binary path resolves to that file
    // THEN it is not usable
    assert_eq!(
        paths.memos_binary(Some(" ~/memos ")),
        MemosBinaryOutcome::Unusable(binary)
    );
}

#[test]
fn memos_working_dir_resolves_only_existing_directories() {
    // GIVEN a temp directory with one directory, one file, and one missing path
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let working = root.join("working");
    std::fs::create_dir(&working).expect("working dir");
    let file = root.join("file");
    std::fs::write(&file, b"file").expect("file");
    let missing = root.join("missing");
    let paths = UserPaths::new(
        root.join("data"),
        resolver(FakeEnv::with_home(root.clone()).cwd(root)),
    );

    // WHEN the configured value is absent, unresolved, a directory, a file, or
    // missing
    // THEN only the existing directory remains a candidate
    assert_eq!(paths.memos_working_dir(None), MemosWorkingDirOutcome::Unset);
    assert_eq!(
        paths.memos_working_dir(Some("   ")),
        MemosWorkingDirOutcome::Unset
    );
    assert_eq!(
        paths.memos_working_dir(Some(" ~missing/working ")),
        MemosWorkingDirOutcome::Unset
    );
    assert_eq!(
        paths.memos_working_dir(Some(" ~/working ")),
        MemosWorkingDirOutcome::Resolved(working)
    );
    let file_value = file.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_working_dir(Some(&file_value)),
        MemosWorkingDirOutcome::Unusable(file)
    );
    let missing_value = missing.to_string_lossy().into_owned();
    assert_eq!(
        paths.memos_working_dir(Some(&missing_value)),
        MemosWorkingDirOutcome::Unusable(missing)
    );
}

#[test]
fn backups_dir_selects_default_for_blank_dot_legacy_name_or_unresolved() {
    // GIVEN a Memospot data directory and an environment that cannot resolve a
    // named user
    let memospot_data = PathBuf::from("/memospot/data");
    let default = memospot_data.join("backups");
    let paths = UserPaths::new(memospot_data, resolver(FakeEnv::with_home("/home/alice")));

    // WHEN the configured value is absent, blank, a dot, the legacy name, or
    // unresolvable
    // THEN each case selects the default backups directory
    for configured in [
        None,
        Some(""),
        Some("   "),
        Some("."),
        Some("backups"),
        Some(" ~missing/backups "),
    ] {
        assert_eq!(
            paths.backups_dir(configured),
            BackupsDirOutcome::Default(default.clone())
        );
    }
}

#[test]
fn backups_dir_resolves_a_configured_path_without_creating_it() {
    // GIVEN a temp directory with a configured backup path that does not exist
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().to_path_buf();
    let expected = root.join("custom-backups");
    let paths = UserPaths::new(
        root.join("data"),
        resolver(FakeEnv::with_home(root.clone()).cwd(root)),
    );

    // WHEN the configured value resolves
    // THEN the path is returned and the caller still owns directory preparation
    assert_eq!(
        paths.backups_dir(Some(" ~/custom-backups ")),
        BackupsDirOutcome::Resolved(expected.clone())
    );
    assert!(!expected.exists());
}
