//! Git metadata helpers for Cargo build scripts.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Emit Cargo rerun hints and export the selected revision as `GIT_HASH` and
/// `GIT_SHORT_HASH` rustc environment variables.
///
/// `hash_override` takes precedence when it is a valid hex revision, even when
/// Git is available. Otherwise, Git HEAD is used. Git rerun hints are emitted
/// only when resolving through Git, so container builds can pass the host
/// worktree revision when Git metadata is unavailable inside the build context.
///
/// A non-empty override that is not 7..=64 ASCII hex digits is ignored with a
/// Cargo warning.
///
/// Returns `Err` if writing the Cargo directives fails.
pub fn emit_build_metadata<W: Write>(
    manifest_dir: &Path,
    hash_override: Option<&str>,
    output: &mut W,
) -> io::Result<()> {
    writeln!(output, "cargo:rerun-if-env-changed=GIT_HASH")?;

    if let Some(raw) = hash_override {
        if let Some(hash) = normalize_hash(raw) {
            return emit_hash(output, hash);
        }
        if !raw.trim().is_empty() {
            writeln!(
                output,
                "cargo:warning=Ignoring invalid GIT_HASH; expected 7..=64 ASCII hex characters"
            )?;
        }
    }

    emit_rerun_hints(manifest_dir, output)?;

    let git_hash = git_output(manifest_dir, &["rev-parse", "--verify", "HEAD"])
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
    if let Some(hash) = git_hash.as_deref().and_then(normalize_hash) {
        emit_hash(output, hash)?;
    }
    Ok(())
}

fn normalize_hash(value: &str) -> Option<&str> {
    let value = value.trim();
    ((7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(value)
}

fn emit_hash<W: Write>(output: &mut W, hash: &str) -> io::Result<()> {
    // Callers pass a hash validated by normalize_hash (>= 7 ASCII hex chars).
    let short_hash = &hash[..7];
    writeln!(output, "cargo:rustc-env=GIT_SHORT_HASH={short_hash}")?;
    writeln!(output, "cargo:rustc-env=GIT_HASH={hash}")
}

fn emit_rerun_hints<W: Write>(manifest_dir: &Path, output: &mut W) -> io::Result<()> {
    let Some(head_path) = git_path(manifest_dir, "HEAD") else {
        return Ok(());
    };
    writeln!(output, "cargo:rerun-if-changed={}", head_path.display())?;

    if let Some(packed_refs_path) = git_path(manifest_dir, "packed-refs") {
        writeln!(
            output,
            "cargo:rerun-if-changed={}",
            packed_refs_path.display()
        )?;
    }

    let Some(head_ref_output) = git_output(manifest_dir, &["symbolic-ref", "-q", "HEAD"])
    else {
        return Ok(());
    };
    let head_ref = String::from_utf8_lossy(&head_ref_output.stdout);
    if let Some(head_ref_path) = git_path(manifest_dir, head_ref.trim()) {
        writeln!(output, "cargo:rerun-if-changed={}", head_ref_path.display())?;
    }
    Ok(())
}

fn git_path(manifest_dir: &Path, path: &str) -> Option<PathBuf> {
    let output = git_output(manifest_dir, &["rev-parse", "--git-path", path])?;
    let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!path.is_empty()).then(|| manifest_dir.join(path))
}

/// Run git command and return output if successful.
fn git_output(manifest_dir: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .args(args)
        .current_dir(manifest_dir)
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_CEILING_DIRECTORIES")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()
        .filter(|output| output.status.success())
}

#[cfg(test)]
mod tests;
