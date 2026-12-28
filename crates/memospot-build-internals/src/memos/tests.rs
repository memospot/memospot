use super::{bundled_version_directive, parse_bundled_version};

#[test]
fn parse_bundled_version_accepts_release_tags() {
    // GIVEN canonical tags as written by download-memos
    // WHEN each is parsed
    // THEN the trimmed tag is returned
    assert_eq!(
        parse_bundled_version("26.11.3"),
        Some("26.11.3".to_string())
    );
    assert_eq!(
        parse_bundled_version("v0.31.0\n"),
        Some("v0.31.0".to_string())
    );
    assert_eq!(
        parse_bundled_version("  26.12.20-dev.3f0390d  "),
        Some("26.12.20-dev.3f0390d".to_string())
    );
    assert_eq!(
        parse_bundled_version("26.12.0+meta"),
        Some("26.12.0+meta".to_string())
    );
}

#[test]
fn parse_bundled_version_rejects_malformed_content() {
    // GIVEN empty or directive-corrupting content
    // WHEN it is parsed
    // THEN nothing is accepted, so no directive is emitted for it
    assert_eq!(parse_bundled_version(""), None);
    assert_eq!(parse_bundled_version("  \n\t "), None);
    assert_eq!(parse_bundled_version("26.11.3\n26.11.4"), None);
    assert_eq!(parse_bundled_version("26.11.3\r\n26.11.4"), None);
    assert_eq!(parse_bundled_version("../26.11.3"), None);
    assert_eq!(
        parse_bundled_version("MEMOSPOT_BUNDLED_MEMOS_VERSION=hijacked"),
        None
    );
    assert_eq!(parse_bundled_version("..."), None);
    assert_eq!(parse_bundled_version("-x"), None);
    assert_eq!(parse_bundled_version("+meta"), None);
    assert_eq!(parse_bundled_version("nightly"), None);
}

#[test]
fn bundled_version_directive_names_the_env_var() {
    // GIVEN a validated tag
    // WHEN the directive is produced
    // THEN it exports exactly that tag under the runtime const's env name
    assert_eq!(
        bundled_version_directive("26.11.3"),
        "cargo:rustc-env=MEMOSPOT_BUNDLED_MEMOS_VERSION=26.11.3"
    );
}
