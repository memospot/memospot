use super::*;
use crate::server_updater::github::{GitHubRelease, ReleaseInfo};

fn release_fixture(json: &str) -> ReleaseInfo {
    let wire: GitHubRelease = serde_json::from_str(json).expect("fixture release parses");
    ReleaseInfo::from(wire)
}

fn asset_names(assets: &[AssetInfo]) -> Vec<&str> {
    assets.iter().map(|asset| asset.name.as_str()).collect()
}

#[test]
fn parse_source_accepts_slugs_and_github_urls() {
    // GIVEN slug and URL spellings of the same source
    // WHEN parsed THEN both normalize to the canonical slug,
    // trailing slashes and `.git` suffixes included
    for input in [
        "usememos/memos",
        "usememos/memos/",
        "usememos/memos.git",
        "github.com/usememos/memos",
        "github.com/usememos/memos/",
        "https://github.com/usememos/memos",
        "https://github.com/usememos/memos.git",
        "  usememos/memos  ",
    ] {
        assert_eq!(
            parse_source(input),
            Ok(ReleaseSource {
                owner: "usememos".to_string(),
                repo: "memos".to_string(),
            }),
            "input: {input}"
        );
    }
}

#[test]
fn parse_source_rejects_invalid_input_without_a_request_shape() {
    // GIVEN inputs that must never reach the API
    for input in [
        "",
        "   ",
        "memos",
        "a/b/c",
        "../memos",
        "usememos/..",
        "usememos/.",
        "user info/memos",
        "https://evil.example.com/usememos/memos",
        "https://github.com:443/usememos/memos",
        "github.com/usememos/memos?tab=readme",
        "github.com/usememos/memos#readme",
        "github.com/usememos",
        "-usememos/memos",
        "usememos/memos/extra",
    ] {
        assert!(parse_source(input).is_err(), "input: {input}");
    }
    assert_eq!(parse_source(""), Err(SourceError::Empty));
}

#[test]
fn glob_match_is_case_insensitive_with_star_and_question_only() {
    // GIVEN patterns and names
    // WHEN matched THEN `*` spans any run, `?` one character,
    // and the whole name must match
    assert!(glob_match(
        "memos-*-linux-x86_64.tar.gz",
        "memos-26.11.3-linux-x86_64.tar.gz"
    ));
    assert!(glob_match(
        "MEMOS-*-LINUX-*.TAR.GZ",
        "memos-v26.12.20-dev.3f0390d-linux-x86_64_v3.tar.gz"
    ));
    assert!(glob_match(
        "memos_26.11.?_linux_amd64.tar.gz",
        "memos_26.11.3_linux_amd64.tar.gz"
    ));
    assert!(!glob_match(
        "memos_26.11.?_linux_amd64.tar.gz",
        "memos_26.11.33_linux_amd64.tar.gz"
    ));
    assert!(!glob_match(
        "*-linux-x86_64.tar.gz",
        "memos-26.11.3-linux-x86_64_v3.tar.gz"
    ));
    assert!(!glob_match(
        "memos-*-linux-arm64.tar.gz",
        "memos-26.11.3-linux-x86_64.tar.gz"
    ));
    assert!(glob_match("*", "anything"));
    assert!(glob_match("", ""));
    assert!(!glob_match("", "x"));
}

#[test]
fn tier_from_features_maps_avx2_then_popcnt() {
    // GIVEN feature combinations
    // WHEN mapped THEN AVX2 wins v3, POPCNT alone v2, neither base
    assert_eq!(tier_from_features(true, true), CpuTier::V3);
    assert_eq!(tier_from_features(true, false), CpuTier::V3);
    assert_eq!(tier_from_features(false, true), CpuTier::V2);
    assert_eq!(tier_from_features(false, false), CpuTier::Base);
}

#[test]
fn candidate_patterns_lock_preset_orders() {
    // GIVEN each preset on each host shape
    // WHEN patterns are produced THEN tier suffixes descend from
    // the detected tier and never exceed it
    let default = parse_source(DEFAULT_PRESET).expect("preset");
    let upstream = parse_source(UPSTREAM_PRESET).expect("preset");
    let custom = parse_source("someone/memos-fork").expect("custom");

    assert_eq!(
        candidate_patterns(
            &default,
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V3 }
        ),
        vec![
            "memos-*-linux-x86_64_v3.tar.gz",
            "memos-*-linux-x86_64_v2.tar.gz",
            "memos-*-linux-x86_64.tar.gz",
        ]
    );
    assert_eq!(
        candidate_patterns(
            &default,
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V2 }
        ),
        vec![
            "memos-*-linux-x86_64_v2.tar.gz",
            "memos-*-linux-x86_64.tar.gz",
        ]
    );
    assert_eq!(
        candidate_patterns(
            &default,
            HostPlatform::Windows,
            HostArch::X86_64 {
                tier: CpuTier::Base
            }
        ),
        vec!["memos-*-windows-x86_64.zip"]
    );
    assert_eq!(
        candidate_patterns(&default, HostPlatform::Darwin, HostArch::Arm64),
        vec!["memos-*-darwin-arm64.tar.gz"]
    );
    assert_eq!(
        candidate_patterns(
            &upstream,
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V3 }
        ),
        vec!["memos_*_linux_amd64.tar.gz", "memos_*_linux_x64.tar.gz",]
    );
    assert_eq!(
        candidate_patterns(&upstream, HostPlatform::Darwin, HostArch::Arm64),
        vec![
            "memos_*_darwin_arm64.tar.gz",
            "memos_*_darwin_aarch64.tar.gz",
        ]
    );
    assert_eq!(
        candidate_patterns(&custom, HostPlatform::Windows, HostArch::Arm64),
        vec![
            "memos-*-windows-arm64.zip",
            "memos_*_windows_arm64.zip",
            "memos-*-windows-aarch64.zip",
            "memos_*_windows_aarch64.zip",
        ]
    );
    assert_eq!(
        candidate_patterns(
            &custom,
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V3 }
        ),
        vec![
            "memos-*-linux-x86_64.tar.gz",
            "memos_*_linux_x86_64.tar.gz",
            "memos_*_linux_amd64.tar.gz",
            "memos-*-linux-amd64.tar.gz",
            "memos_*_linux_x64.tar.gz",
            "memos-*-linux-x64.tar.gz",
        ]
    );
}

#[test]
fn auto_resolution_matches_recorded_memospot_builds_releases() {
    // GIVEN recorded memospot-builds responses for a stable tag
    // (assets without the `v` prefix) and a dev tag (assets with
    // it)
    let stable = release_fixture(include_str!("tests/fixtures/memospot-builds-26.11.3.json"));
    let dev = release_fixture(include_str!(
        "tests/fixtures/memospot-builds-26.12.20-dev.json"
    ));
    let source = parse_source(DEFAULT_PRESET).expect("preset");

    // WHEN auto-resolved on Linux x86_64 THEN the detected tier
    // descends v3, v2, base and each era picks its own asset
    for (release, expected_v3, expected_base) in [
        (
            &stable,
            "memos-26.11.3-linux-x86_64_v3.tar.gz",
            "memos-26.11.3-linux-x86_64.tar.gz",
        ),
        (
            &dev,
            "memos-v26.12.20-dev.3f0390d-linux-x86_64_v3.tar.gz",
            "memos-v26.12.20-dev.3f0390d-linux-x86_64.tar.gz",
        ),
    ] {
        let v3 = resolve_assets(
            &source,
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V3 },
            &release.assets,
            None,
        );
        assert_eq!(asset_names(&v3.matches), vec![expected_v3]);
        assert_eq!(
            v3.pattern_used.as_deref(),
            Some("memos-*-linux-x86_64_v3.tar.gz")
        );

        let base = resolve_assets(
            &source,
            HostPlatform::Linux,
            HostArch::X86_64 {
                tier: CpuTier::Base,
            },
            &release.assets,
            None,
        );
        assert_eq!(asset_names(&base.matches), vec![expected_base]);
        // AND the base pattern is recorded as the one used
        assert_eq!(
            base.pattern_used.as_deref(),
            Some("memos-*-linux-x86_64.tar.gz")
        );
    }

    // AND on Windows arm64 and macOS arm64 the platform tokens map
    let windows = resolve_assets(
        &source,
        HostPlatform::Windows,
        HostArch::Arm64,
        &stable.assets,
        None,
    );
    assert_eq!(
        asset_names(&windows.matches),
        vec!["memos-26.11.3-windows-arm64.zip"]
    );
    let macos = resolve_assets(
        &source,
        HostPlatform::Darwin,
        HostArch::Arm64,
        &stable.assets,
        None,
    );
    assert_eq!(
        asset_names(&macos.matches),
        vec!["memos-26.11.3-darwin-arm64.tar.gz"]
    );
}

#[test]
fn auto_resolution_matches_recorded_upstream_release() {
    // GIVEN the recorded upstream release response
    let release = release_fixture(include_str!("tests/fixtures/usememos-26.11.3.json"));
    let source = parse_source(UPSTREAM_PRESET).expect("preset");

    // WHEN resolved per host THEN exactly the upstream asset for
    // that platform/architecture matches
    for (platform, arch, expected) in [
        (
            HostPlatform::Linux,
            HostArch::X86_64 { tier: CpuTier::V3 },
            "memos_26.11.3_linux_amd64.tar.gz",
        ),
        (
            HostPlatform::Linux,
            HostArch::Arm64,
            "memos_26.11.3_linux_arm64.tar.gz",
        ),
        (
            HostPlatform::Darwin,
            HostArch::X86_64 {
                tier: CpuTier::Base,
            },
            "memos_26.11.3_darwin_amd64.tar.gz",
        ),
        (
            HostPlatform::Darwin,
            HostArch::Arm64,
            "memos_26.11.3_darwin_arm64.tar.gz",
        ),
        (
            HostPlatform::Windows,
            HostArch::X86_64 { tier: CpuTier::V2 },
            "memos_26.11.3_windows_amd64.zip",
        ),
        (
            HostPlatform::Windows,
            HostArch::Arm64,
            "memos_26.11.3_windows_arm64.zip",
        ),
    ] {
        let resolved = resolve_assets(&source, platform, arch, &release.assets, None);
        assert_eq!(
            asset_names(&resolved.matches),
            vec![expected],
            "{platform:?} {arch:?}"
        );
    }
}

#[test]
fn glob_override_is_a_single_pattern_and_blank_means_auto() {
    // GIVEN a release and an edited glob
    let release = release_fixture(include_str!("tests/fixtures/memospot-builds-26.11.3.json"));
    let source = parse_source(DEFAULT_PRESET).expect("preset");

    // WHEN the override matches several assets THEN all of them
    // are returned for the picker instead of descending tiers
    let multi = resolve_assets(
        &source,
        HostPlatform::Linux,
        HostArch::X86_64 { tier: CpuTier::V3 },
        &release.assets,
        Some("memos-*-linux-x86_64*.tar.gz"),
    );
    assert_eq!(
        asset_names(&multi.matches),
        vec![
            "memos-26.11.3-linux-x86_64.tar.gz",
            "memos-26.11.3-linux-x86_64_v2.tar.gz",
            "memos-26.11.3-linux-x86_64_v3.tar.gz",
        ]
    );
    assert_eq!(
        multi.pattern_used.as_deref(),
        Some("memos-*-linux-x86_64*.tar.gz")
    );

    // AND a blank override falls back to auto mode
    let blank = resolve_assets(
        &source,
        HostPlatform::Linux,
        HostArch::X86_64 { tier: CpuTier::V3 },
        &release.assets,
        Some("  "),
    );
    assert_eq!(
        asset_names(&blank.matches),
        vec!["memos-26.11.3-linux-x86_64_v3.tar.gz"]
    );

    // AND zero matches keep every available asset for the error list
    let zero = resolve_assets(
        &source,
        HostPlatform::Linux,
        HostArch::X86_64 { tier: CpuTier::V3 },
        &release.assets,
        Some("memos-*-plan9-*.tar.gz"),
    );
    assert!(zero.matches.is_empty());
    assert_eq!(zero.pattern_used.as_deref(), Some("memos-*-plan9-*.tar.gz"));
}

#[test]
fn checksum_asset_discovery_covers_both_real_names() {
    // GIVEN the recorded releases of both presets
    let memospot = release_fixture(include_str!("tests/fixtures/memospot-builds-26.11.3.json"));
    let upstream = release_fixture(include_str!("tests/fixtures/usememos-26.11.3.json"));

    // WHEN discovered THEN the SHA256SUMS file wins for
    // memospot-builds and checksums.txt for upstream
    assert_eq!(
        find_checksum_asset(&memospot.assets).map(|asset| asset.name),
        Some("memos-26.11.3_SHA256SUMS.txt".to_string())
    );
    assert_eq!(
        find_checksum_asset(&upstream.assets).map(|asset| asset.name),
        Some("checksums.txt".to_string())
    );
}

#[test]
fn checksum_lookup_parses_entries_and_detects_conflicts() {
    // GIVEN checksum text in the shapes both presets publish
    let hash_a = "a".repeat(64);
    let hash_b = "b".repeat(64);
    let text = format!(
        "{hash_a}  memos-26.11.3-linux-x86_64.tar.gz\n{hash_b} *path/to/memos-26.11.3-windows-x86_64.zip\nnot-a-hash  memos-26.11.3-linux-arm64.tar.gz\n"
    );

    // WHEN looked up THEN plain and `*`-prefixed entries resolve
    // by basename and malformed lines are skipped
    assert_eq!(
        lookup_checksum(&text, "memos-26.11.3-linux-x86_64.tar.gz"),
        ChecksumLookup::Found(hash_a.clone())
    );
    assert_eq!(
        lookup_checksum(&text, "memos-26.11.3-windows-x86_64.zip"),
        ChecksumLookup::Found(hash_b.clone())
    );
    // AND filenames containing spaces parse by remainder, not token
    let spaced = format!("{hash_a}  memos 26.11.3 linux.tar.gz\n");
    assert_eq!(
        lookup_checksum(&spaced, "memos 26.11.3 linux.tar.gz"),
        ChecksumLookup::Found(hash_a.clone())
    );
    assert_eq!(
        lookup_checksum(&text, "memos-26.11.3-linux-arm64.tar.gz"),
        ChecksumLookup::Missing
    );

    // AND conflicting duplicates for one basename abort as a conflict
    let conflicted = format!("{text}{hash_b}  memos-26.11.3-linux-x86_64.tar.gz\n");
    assert_eq!(
        lookup_checksum(&conflicted, "memos-26.11.3-linux-x86_64.tar.gz"),
        ChecksumLookup::Conflict
    );

    // AND identical duplicates stay a single found entry
    let duplicated = format!("{text}{hash_a}  memos-26.11.3-linux-x86_64.tar.gz\n");
    assert_eq!(
        lookup_checksum(&duplicated, "memos-26.11.3-linux-x86_64.tar.gz"),
        ChecksumLookup::Found(hash_a)
    );
}

#[test]
fn version_relation_uses_normalized_semver_only_when_both_parse() {
    // GIVEN current and candidate tag spellings
    // WHEN related THEN leading `v` is ignored and unparseable
    // sides stay unknown
    assert_eq!(
        version_relation("26.11.3", "v26.11.3"),
        VersionRelation::Current
    );
    assert_eq!(
        version_relation("v0.24.1", "0.24.1"),
        VersionRelation::Current
    );
    assert_eq!(
        version_relation("26.11.3", "26.12.0"),
        VersionRelation::Newer
    );
    assert_eq!(
        version_relation("26.12.0", "26.11.3"),
        VersionRelation::Older
    );
    assert_eq!(
        version_relation("26.11.3", "26.12.20-dev.3f0390d"),
        VersionRelation::Newer
    );
    assert_eq!(
        version_relation("nightly", "26.11.3"),
        VersionRelation::Unknown
    );
    assert_eq!(version_relation("26.11.3", ""), VersionRelation::Unknown);
    // Build metadata never affects precedence or equality.
    assert_eq!(
        version_relation("26.12.0", "26.12.0+meta"),
        VersionRelation::Current
    );
    assert_eq!(
        version_relation("26.12.0+meta", "26.12.1"),
        VersionRelation::Newer
    );
}

#[test]
fn recorded_binary_version_matches_its_release_tag() {
    // GIVEN the recorded profile response of a real
    // memospot-builds binary (tag 26.12.20-dev.3f0390d)
    let profile: serde_json::Value =
        serde_json::from_str(include_str!("tests/fixtures/reported-version.json"))
            .expect("fixture profile parses");
    let reported = profile["version"].as_str().expect("version field");

    // WHEN normalized THEN it equals the release tag exactly, so
    // the both-parse gate accepts the healthy install
    assert_eq!(
        normalize_version(reported),
        normalize_version("26.12.20-dev.3f0390d")
    );
    assert_eq!(
        version_relation("26.12.20-dev.3f0390d", reported),
        VersionRelation::Current
    );
}

#[test]
fn bundled_relation_claims_drift_only_when_both_versions_are_known() {
    // GIVEN current and bundled versions, either side optionally missing
    // WHEN the bundled relation is computed THEN known pairs compare
    // like version_relation (bundled as candidate, so Newer means the
    // bundle is ahead of what is running) AND any missing or
    // unparsable side stays Unknown, because drift must never be
    // claimed from one known version
    assert_eq!(
        bundled_relation(Some("26.11.3"), Some("26.12.0")),
        VersionRelation::Newer
    );
    assert_eq!(
        bundled_relation(Some("26.12.0"), Some("26.11.3")),
        VersionRelation::Older
    );
    assert_eq!(
        bundled_relation(Some("26.12.0"), Some("v26.12.0+meta")),
        VersionRelation::Current
    );
    assert_eq!(
        bundled_relation(None, Some("26.12.0")),
        VersionRelation::Unknown
    );
    assert_eq!(
        bundled_relation(Some("26.11.3"), None),
        VersionRelation::Unknown
    );
    assert_eq!(bundled_relation(None, None), VersionRelation::Unknown);
    assert_eq!(
        bundled_relation(Some("nightly"), Some("26.12.0")),
        VersionRelation::Unknown
    );
}
