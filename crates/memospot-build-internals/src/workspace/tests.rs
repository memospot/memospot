use super::find_workspace_root_from;
use std::{fs, path::Path};

fn write(path: &Path, contents: &str) {
    fs::write(path, contents).expect("test file should be writable");
}

#[test]
fn finds_workspace_manifest_root_without_git() {
    // GIVEN a copied source tree with a workspace manifest and no `.git`,
    // like the scratch tree cargo-mutants builds in
    let root = tempfile::tempdir().expect("tempdir should be created");
    write(&root.path().join("Cargo.toml"), "[workspace]\n");
    let member_dir = root.path().join("crates/memospot");
    fs::create_dir_all(&member_dir).expect("member dir should be created");

    // WHEN searching upward from a member crate
    let found = find_workspace_root_from(&member_dir);

    // THEN the workspace manifest directory is the root
    assert_eq!(found, Some(root.path().to_path_buf()));
}

#[test]
fn skips_member_manifests_that_only_reference_the_workspace() {
    // GIVEN a member manifest using inherited workspace values above the root manifest
    let root = tempfile::tempdir().expect("tempdir should be created");
    write(&root.path().join("Cargo.toml"), "[workspace]\n");
    let member_dir = root.path().join("crates/memospot");
    fs::create_dir_all(&member_dir).expect("member dir should be created");
    write(
        &member_dir.join("Cargo.toml"),
        "[package]\nname = \"memospot\"\nversion = { workspace = true }\n",
    );

    // WHEN searching upward from the member crate
    let found = find_workspace_root_from(&member_dir);

    // THEN the search passes the member and finds the root manifest
    assert_eq!(found, Some(root.path().to_path_buf()));
}

#[test]
fn accepts_repository_markers_as_fallback_without_workspace_table() {
    // GIVEN a manifest without a workspace table beside `.git` and `.gitattributes`
    let root = tempfile::tempdir().expect("tempdir should be created");
    write(
        &root.path().join("Cargo.toml"),
        "[package]\nname = \"memospot\"\n",
    );
    write(&root.path().join(".gitattributes"), "* text=lf\n");
    fs::create_dir(root.path().join(".git")).expect("`.git` marker should be created");
    let member_dir = root.path().join("crates/memospot");
    fs::create_dir_all(&member_dir).expect("member dir should be created");

    // WHEN searching upward from a member crate
    let found = find_workspace_root_from(&member_dir);

    // THEN the repository marker directory is the root
    assert_eq!(found, Some(root.path().to_path_buf()));
}

#[test]
fn returns_none_without_any_workspace_marker() {
    // GIVEN a directory tree with no workspace manifest or repository markers
    let root = tempfile::tempdir().expect("tempdir should be created");
    let member_dir = root.path().join("crates/memospot");
    fs::create_dir_all(&member_dir).expect("member dir should be created");

    // WHEN searching upward from a member crate
    let found = find_workspace_root_from(&member_dir);

    // THEN no root is reported
    assert_eq!(found, None);
}
