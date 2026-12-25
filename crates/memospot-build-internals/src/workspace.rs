//! Workspace and Cargo build-path discovery helpers.

use std::{
    env,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

/// Walk upward from the current directory until the workspace markers are found.
pub fn find_workspace_root() -> Option<PathBuf> {
    find_workspace_root_from(env::current_dir().ok()?)
}

/// Walk upward from `start_dir` until the workspace root is found.
///
/// The primary marker is a `Cargo.toml` declaring a `[workspace]` table.
/// It survives copied source trees (cargo-mutants, source tarballs, and
/// Docker build contexts), none of which carry `.git`. A `Cargo.toml`
/// beside both `.git` and `.gitattributes` is accepted as a fallback,
/// preserving the historical repository-root check.
pub fn find_workspace_root_from(start_dir: impl AsRef<Path>) -> Option<PathBuf> {
    let mut current_dir = start_dir.as_ref().to_path_buf();

    loop {
        if is_workspace_root(&current_dir) {
            return Some(current_dir);
        }
        if !current_dir.pop() {
            return None;
        }
    }
}

/// Whether `dir` holds the workspace root: its `Cargo.toml` declares a
/// workspace table, or it pairs a `Cargo.toml` with the `.git` and
/// `.gitattributes` repository markers.
fn is_workspace_root(dir: &Path) -> bool {
    let manifest = dir.join("Cargo.toml");
    manifest_declares_workspace(&manifest)
        || (manifest.exists()
            && dir.join(".git").exists()
            && dir.join(".gitattributes").exists())
}

/// Whether a manifest declares `[workspace]` or a `[workspace.…]` table,
/// ignoring whitespace so `[ workspace ]` spelling still matches.
fn manifest_declares_workspace(manifest: &Path) -> bool {
    let Ok(contents) = fs::read_to_string(manifest) else {
        return false;
    };
    contents.lines().any(|line| {
        let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
        compact.starts_with("[workspace]") || compact.starts_with("[workspace.")
    })
}

#[cfg(test)]
mod tests;

/// Resolve Cargo's target directory from a build script's `OUT_DIR` path.
///
/// Returns `None` when `out_dir` has no ancestor named `build`.
pub fn find_target_dir(out_dir: &Path) -> Option<PathBuf> {
    out_dir
        .ancestors()
        .find(|path| path.file_name() == Some(OsStr::new("build")))
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}
