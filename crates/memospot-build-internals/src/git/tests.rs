use super::emit_build_metadata;
use std::path::Path;

const RERUN_HINT: &str = "cargo:rerun-if-env-changed=GIT_HASH\n";
const INVALID_WARNING: &str =
    "cargo:warning=Ignoring invalid GIT_HASH; expected 7..=64 ASCII hex characters\n";

fn emit(hash_override: Option<&str>) -> String {
    let mut output = Vec::new();
    emit_build_metadata(
        Path::new("/nonexistent/memospot-build-metadata-test"),
        hash_override,
        &mut output,
    )
    .expect("build metadata output should be writable");
    String::from_utf8(output).expect("build metadata output should be UTF-8")
}

#[test]
fn prefers_a_valid_environment_hash() {
    // GIVEN a valid override
    let hash = "a".repeat(40);

    // WHEN emitting build metadata
    let output = emit(Some(hash.as_str()));

    // THEN both hash environment variables are emitted without a warning
    assert_eq!(
        output,
        format!(
            "{RERUN_HINT}cargo:rustc-env=GIT_SHORT_HASH=aaaaaaa\ncargo:rustc-env=GIT_HASH={hash}\n"
        )
    );
}

#[test]
fn warns_and_ignores_an_invalid_environment_hash() {
    // GIVEN an invalid non-empty override
    // WHEN emitting build metadata
    let output = emit(Some("not-a-hash"));

    // THEN the warning is emitted and no hash is exported
    assert_eq!(output, format!("{RERUN_HINT}{INVALID_WARNING}"));
}

#[test]
fn ignores_blank_environment_hashes_without_warning() {
    // GIVEN a whitespace-only override
    // WHEN emitting build metadata
    let output = emit(Some("   \n"));

    // THEN no warning or hash is emitted
    assert_eq!(output, RERUN_HINT);
}

#[test]
fn trims_and_accepts_abbreviated_and_sha256_hashes() {
    // GIVEN an abbreviated hash with whitespace and a 64-character hash
    let abbreviated = "  abc1234\n";
    let sha256 = "e".repeat(64);

    // WHEN emitting build metadata
    let abbreviated_output = emit(Some(abbreviated));
    let sha256_output = emit(Some(sha256.as_str()));

    // THEN both are exported
    assert_eq!(
        abbreviated_output,
        format!(
            "{RERUN_HINT}cargo:rustc-env=GIT_SHORT_HASH=abc1234\ncargo:rustc-env=GIT_HASH=abc1234\n"
        )
    );
    assert_eq!(
        sha256_output,
        format!(
            "{RERUN_HINT}cargo:rustc-env=GIT_SHORT_HASH=eeeeeee\ncargo:rustc-env=GIT_HASH={sha256}\n"
        )
    );
}

#[test]
fn rejects_short_and_overlong_hashes() {
    // GIVEN 6- and 65-character hashes
    let short = "a".repeat(6);
    let overlong = "a".repeat(65);

    // WHEN emitting build metadata
    let short_output = emit(Some(short.as_str()));
    let overlong_output = emit(Some(overlong.as_str()));

    // THEN both are rejected with warnings
    assert_eq!(short_output, format!("{RERUN_HINT}{INVALID_WARNING}"));
    assert_eq!(overlong_output, format!("{RERUN_HINT}{INVALID_WARNING}"));
}

#[test]
fn emits_only_the_rerun_hint_without_a_hash() {
    // GIVEN no override and no git repository
    // WHEN emitting build metadata
    let output = emit(None);

    // THEN only the environment rerun hint is emitted
    assert_eq!(output, RERUN_HINT);
}
