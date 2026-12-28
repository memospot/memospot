//! Build-time management of the bundled Memos server artifacts.

#[cfg(test)]
mod tests;

use std::{fs, path::Path};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

const TARGETS: [&str; 5] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc.exe",
    "aarch64-pc-windows-msvc.exe",
];

/// Parse the canonical bundled Memos tag from `MEMOS_VERSION.txt` content.
///
/// Surrounding whitespace is trimmed. The tag must then start
/// alphanumeric, carry at least one digit, and use only tag
/// characters (`[A-Za-z0-9._+-]`, which includes a leading `v`);
/// anything else — internal whitespace, control characters, path
/// separators, punctuation-only content — is rejected so a
/// malformed file cannot corrupt the emitted compiler directive
/// or reach UI/version-gate strings.
pub(crate) fn parse_bundled_version(content: &str) -> Option<String> {
    let tag = content.trim();
    let valid = tag
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && tag.bytes().any(|byte| byte.is_ascii_digit())
        && tag.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-')
        });
    valid.then(|| tag.to_string())
}

/// The Cargo directive exporting `tag` to the memospot crate as
/// `MEMOSPOT_BUNDLED_MEMOS_VERSION`. Callers pass a tag validated by
/// [`parse_bundled_version`].
pub(crate) fn bundled_version_directive(tag: &str) -> String {
    format!("cargo:rustc-env=MEMOSPOT_BUNDLED_MEMOS_VERSION={tag}")
}

/// Emit the bundled-version directive for a downloaded `server-dist` tree.
///
/// Only real builds reach this path (dummy-binary builds skip it),
/// so a missing or malformed version file warns: the runtime then
/// reports the bundled version as unknown instead of a fabricated
/// tag, and the build log says why.
fn emit_bundled_version(server_dist: &Path) {
    let version_file = server_dist.join("MEMOS_VERSION.txt");
    // Every non-emitting path also emits an empty directive, so an
    // ambient MEMOSPOT_BUNDLED_MEMOS_VERSION in the builder's
    // environment can never be read by option_env! as a baked tag.
    match fs::read_to_string(&version_file) {
        Ok(content) => match parse_bundled_version(&content) {
            Some(tag) => println!("{}", bundled_version_directive(&tag)),
            None => {
                println!(
                    "cargo:warning=Ignoring invalid bundled Memos version in {}",
                    version_file.display()
                );
                println!("{}", bundled_version_directive(""));
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "cargo:warning=No bundled Memos version file at {}; \
                 the bundled version will be reported as unknown",
                version_file.display()
            );
            println!("{}", bundled_version_directive(""));
        }
        Err(error) => {
            println!(
                "cargo:warning=Could not read bundled Memos version file {}: {error}",
                version_file.display()
            );
            println!("{}", bundled_version_directive(""));
        }
    }
}

/// Create required build directories and prepare known Memos server artifacts.
///
/// When `create_dummy_binaries` is true, missing target binaries are seeded with
/// zero-byte placeholders for test and lint builds.
///
/// Existing binaries at least 1 KiB in size receive executable permissions on Unix.
pub fn ensure_dependencies(workspace_root: &Path, create_dummy_binaries: bool) {
    let src_ui = workspace_root.join("src-ui/build");
    fs::create_dir_all(&src_ui).expect("failed to create src-ui/build");

    let server_dist = workspace_root.join("server-dist");
    fs::create_dir_all(&server_dist).expect("failed to create server-dist");

    let dist_path = server_dist
        .canonicalize()
        .expect("failed to canonicalize server-dist path");
    println!("cargo:rerun-if-changed={}", dist_path.display());

    for target in TARGETS {
        let target_bin = dist_path.join(format!("memos-{target}"));

        if !target_bin.exists() {
            if create_dummy_binaries {
                fs::File::create(&target_bin).expect("failed to create dummy binary");
            } else {
                continue;
            }
        }

        #[cfg(unix)]
        {
            let meta = fs::metadata(&target_bin).expect("failed to get file metadata");
            if meta.size() < 1024 {
                continue;
            }
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&target_bin, perms).expect("failed to set file permissions");
        }
    }

    // Dummy-binary builds must not bake a tag left over from an earlier
    // download: there is no real bundled binary for it to describe.
    // The empty directive also overrides any ambient value.
    if !create_dummy_binaries {
        emit_bundled_version(&dist_path);
    } else {
        println!("{}", bundled_version_directive(""));
    }
}

/// Remove a zero-byte `memos` sidecar from `target_dir`.
///
/// `target_os` determines whether the sidecar name includes the Windows `.exe`
/// suffix. This removes stale placeholders before a normal build uses the target
/// directory.
pub fn cleanup_dummy_dependency(target_dir: &Path, target_os: &str) {
    let memos_bin = target_dir.join(if target_os == "windows" {
        "memos.exe"
    } else {
        "memos"
    });
    if !memos_bin.exists() {
        return;
    }

    memos_bin
        .metadata()
        .map(|meta| meta.len() == 0 && fs::remove_file(memos_bin).is_ok())
        .ok();
}
