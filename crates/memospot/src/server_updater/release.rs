//! Pure release-source and asset-matching domain logic.
//!
//! Source parsing, the internal `*`/`?` glob matcher, per-preset
//! candidate patterns, CPU tiers, version relations, and checksum
//! discovery/parsing. No I/O: the caller supplies the host
//! platform, architecture, and detected tier, which keeps every
//! rule table-testable on any host.

#[cfg(test)]
mod tests;

use super::github::AssetInfo;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub(crate) const DEFAULT_PRESET: &str = "memospot/memos-builds";
pub(crate) const UPSTREAM_PRESET: &str = "usememos/memos";

/// A validated `owner/repo` release source.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseSource {
    pub owner: String,
    pub repo: String,
}

impl ReleaseSource {
    /// The canonical `owner/repo` slug.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Whether this source is the default memospot-builds preset.
    pub fn is_default_preset(&self) -> bool {
        self.slug().eq_ignore_ascii_case(DEFAULT_PRESET)
    }

    /// Whether this source is the upstream usememos preset.
    pub fn is_upstream_preset(&self) -> bool {
        self.slug().eq_ignore_ascii_case(UPSTREAM_PRESET)
    }
}

impl std::fmt::Display for ReleaseSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.slug())
    }
}

/// Why source input was rejected. Carries no request: invalid
/// input must error inline without any GitHub call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    Empty,
    /// Not a slug and not a `github.com/owner/repo` URL.
    Malformed,
    /// A segment carries characters outside the allowed set.
    InvalidSegment(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "source is empty"),
            Self::Malformed => {
                write!(f, "source must be an owner/repo slug or a github.com URL")
            }
            Self::InvalidSegment(segment) => {
                write!(f, "source segment is invalid: {segment}")
            }
        }
    }
}

impl std::error::Error for SourceError {}

/// Parse a slug (`owner/repo`) or a `github.com/owner/repo` URL.
///
/// Trailing slashes and a trailing `.git` are normalized away.
/// The host, when present, must be exactly `github.com` with no
/// userinfo, port, query, or fragment; other hosts are rejected.
pub fn parse_source(input: &str) -> Result<ReleaseSource, SourceError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(SourceError::Empty);
    }
    // Prefix matching stays on the original string at constant
    // ASCII prefix lengths: offsets derived from a lowercased
    // copy can land mid-character when lowercasing changes byte
    // length (e.g. `İ`), which would panic on user input.
    let strip_ci = |prefix: &str| -> Option<&str> {
        let head = trimmed.get(..prefix.len())?;
        head.eq_ignore_ascii_case(prefix)
            .then(|| &trimmed[prefix.len()..])
    };
    let path = if let Some(rest) = strip_ci("https://github.com/") {
        rest
    } else if let Some(rest) = strip_ci("http://github.com/") {
        rest
    } else if trimmed.contains("://") {
        return Err(SourceError::Malformed);
    } else if let Some(rest) = strip_ci("github.com") {
        let Some(rest) = rest.strip_prefix('/') else {
            return Err(SourceError::Malformed);
        };
        rest
    } else {
        trimmed
    };
    if path.contains(['?', '#', '@']) {
        return Err(SourceError::Malformed);
    }
    let normalized = path.trim_end_matches('/');
    let normalized = normalized.strip_suffix(".git").unwrap_or(normalized);
    let normalized = normalized.trim_end_matches('/');
    let mut segments = normalized.split('/');
    let (Some(owner), Some(repo), None) = (segments.next(), segments.next(), segments.next())
    else {
        return Err(SourceError::Malformed);
    };
    validate_segment(owner, true)?;
    validate_segment(repo, false)?;
    Ok(ReleaseSource {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

fn validate_segment(segment: &str, is_owner: bool) -> Result<(), SourceError> {
    let valid_charset = if is_owner {
        segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    } else {
        segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    };
    let invalid = segment.is_empty()
        || segment == "."
        || segment == ".."
        || !valid_charset
        || (is_owner && (segment.starts_with('-') || segment.ends_with('-')));
    if invalid {
        return Err(SourceError::InvalidSegment(segment.to_string()));
    }
    Ok(())
}

/// Case-insensitive glob match with only `*` and `?` wildcards,
/// matched against the whole name.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    glob_match_chars(&pattern, &name)
}

fn glob_match_chars(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0usize, 0usize);
    let (mut star_p, mut star_n) = (usize::MAX, 0usize);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star_p = p;
            star_n = n;
            p += 1;
        } else if star_p != usize::MAX {
            p = star_p + 1;
            star_n += 1;
            n = star_n;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Host operating system, in release-asset token terms.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum HostPlatform {
    Darwin,
    Linux,
    Windows,
}

impl HostPlatform {
    pub fn from_os(os: &str) -> Option<Self> {
        match os {
            "macos" => Some(Self::Darwin),
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }

    fn token(self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Linux => "linux",
            Self::Windows => "windows",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Windows => "zip",
            _ => "tar.gz",
        }
    }
}

/// x86_64 micro-architecture tier. Tiers rank descending; a
/// candidate never exceeds the detected tier.
// Tier detection (and therefore `tier_from_features` below) is live
// only on x86_64; off that target the mapping and the V2/V3
// variants are inert by design, so allow the resulting dead code
// rather than cfg-splitting the enum and its matches.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub enum CpuTier {
    Base,
    V2,
    V3,
}

/// Map detected CPU features to a tier. Pure so the rule is
/// testable on any host; the production shim gathers features.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn tier_from_features(has_avx2: bool, has_popcnt: bool) -> CpuTier {
    if has_avx2 {
        CpuTier::V3
    } else if has_popcnt {
        CpuTier::V2
    } else {
        CpuTier::Base
    }
}

/// Detected tier on this host; `None` off x86_64, where tiers do
/// not exist.
pub fn detect_cpu_tier() -> Option<CpuTier> {
    #[cfg(target_arch = "x86_64")]
    {
        Some(tier_from_features(
            std::is_x86_feature_detected!("avx2"),
            std::is_x86_feature_detected!("popcnt"),
        ))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// This host's platform and architecture for asset selection.
pub fn host_platform_arch() -> Result<(HostPlatform, HostArch), AssetError> {
    let platform = HostPlatform::from_os(std::env::consts::OS)
        .ok_or_else(|| AssetError::UnsupportedPlatform(std::env::consts::OS.to_string()))?;
    let arch = HostArch::from_arch(std::env::consts::ARCH, detect_cpu_tier())
        .ok_or_else(|| AssetError::UnsupportedArch(std::env::consts::ARCH.to_string()))?;
    Ok((platform, arch))
}

/// Host CPU architecture relevant to asset selection.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum HostArch {
    Arm64,
    X86_64 { tier: CpuTier },
}

impl HostArch {
    /// Classify a `std::env::consts::ARCH` value. Unsupported
    /// architectures return `None` and surface inline in the UI.
    pub fn from_arch(arch: &str, tier: Option<CpuTier>) -> Option<Self> {
        match arch {
            "aarch64" => Some(Self::Arm64),
            "x86_64" => Some(Self::X86_64 {
                tier: tier.unwrap_or(CpuTier::Base),
            }),
            _ => None,
        }
    }
}

/// Why candidate patterns cannot be produced for this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetError {
    UnsupportedPlatform(String),
    UnsupportedArch(String),
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedPlatform(os) => write!(f, "unsupported operating system: {os}"),
            Self::UnsupportedArch(arch) => write!(f, "unsupported CPU architecture: {arch}"),
        }
    }
}

impl std::error::Error for AssetError {}

/// Ordered concrete candidate patterns for a host: preset
/// defaults (memospot-builds tier suffixes descending from the
/// detected tier; platform-token patterns for upstream and other
/// sources). The first pattern with any match wins.
pub fn candidate_patterns(
    source: &ReleaseSource,
    platform: HostPlatform,
    arch: HostArch,
) -> Vec<String> {
    let plat = platform.token();
    let ext = platform.extension();
    match arch {
        HostArch::Arm64 => {
            if source.is_upstream_preset() {
                vec![
                    format!("memos_*_{plat}_arm64.{ext}"),
                    format!("memos_*_{plat}_aarch64.{ext}"),
                ]
            } else if source.is_default_preset() {
                vec![format!("memos-*-{plat}-arm64.{ext}")]
            } else {
                vec![
                    format!("memos-*-{plat}-arm64.{ext}"),
                    format!("memos_*_{plat}_arm64.{ext}"),
                    format!("memos-*-{plat}-aarch64.{ext}"),
                    format!("memos_*_{plat}_aarch64.{ext}"),
                ]
            }
        }
        HostArch::X86_64 { tier } => {
            if source.is_upstream_preset() {
                vec![
                    format!("memos_*_{plat}_amd64.{ext}"),
                    format!("memos_*_{plat}_x64.{ext}"),
                ]
            } else if source.is_default_preset() {
                let suffixes: &[&str] = match tier {
                    CpuTier::V3 => &["_v3", "_v2", ""],
                    CpuTier::V2 => &["_v2", ""],
                    CpuTier::Base => &[""],
                };
                suffixes
                    .iter()
                    .map(|suffix| format!("memos-*-{plat}-x86_64{suffix}.{ext}"))
                    .collect()
            } else {
                vec![
                    format!("memos-*-{plat}-x86_64.{ext}"),
                    format!("memos_*_{plat}_x86_64.{ext}"),
                    format!("memos_*_{plat}_amd64.{ext}"),
                    format!("memos-*-{plat}-amd64.{ext}"),
                    format!("memos_*_{plat}_x64.{ext}"),
                    format!("memos-*-{plat}-x64.{ext}"),
                ]
            }
        }
    }
}

/// Outcome of resolving a release's assets against a glob.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct AssetResolution {
    /// The pattern that produced the matches (`None` in auto mode
    /// when no candidate matched).
    pub pattern_used: Option<String>,
    pub matches: Vec<AssetInfo>,
}

/// Resolve assets: an explicit non-empty glob override is a
/// single pattern; otherwise candidates walk in order and the
/// first with any match wins.
pub fn resolve_assets(
    source: &ReleaseSource,
    platform: HostPlatform,
    arch: HostArch,
    assets: &[AssetInfo],
    glob_override: Option<&str>,
) -> AssetResolution {
    if let Some(pattern) = glob_override.map(str::trim).filter(|p| !p.is_empty()) {
        let matches = matching_assets(pattern, assets);
        return AssetResolution {
            pattern_used: Some(pattern.to_string()),
            matches,
        };
    }
    for pattern in candidate_patterns(source, platform, arch) {
        let matches = matching_assets(&pattern, assets);
        if !matches.is_empty() {
            return AssetResolution {
                pattern_used: Some(pattern),
                matches,
            };
        }
    }
    AssetResolution {
        pattern_used: None,
        matches: Vec::new(),
    }
}

fn matching_assets(pattern: &str, assets: &[AssetInfo]) -> Vec<AssetInfo> {
    assets
        .iter()
        .filter(|asset| glob_match(pattern, &asset.name))
        .cloned()
        .collect()
}

/// Strip a leading `v` before a digit and any `+build` metadata,
/// then parse as semver. Build metadata never participates in
/// precedence or equality elsewhere (frontend included), so a
/// `26.12.0+meta` report still matches the `26.12.0` tag.
/// Release tags (`26.11.3`, `v0.31.0`, `26.12.20-dev.3f0390d`)
/// and server-reported versions share this normalization.
pub fn normalize_version(value: &str) -> Option<semver::Version> {
    let trimmed = value.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(trimmed);
    let without_build = stripped.split('+').next().unwrap_or(stripped);
    semver::Version::parse(without_build).ok()
}

/// How a release tag relates to the currently running version.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionRelation {
    Current,
    Newer,
    Older,
    Unknown,
}

/// Relation of `candidate` to `current`; `Unknown` unless both
/// sides parse after normalization.
pub fn version_relation(current: &str, candidate: &str) -> VersionRelation {
    let (Some(current), Some(candidate)) =
        (normalize_version(current), normalize_version(candidate))
    else {
        return VersionRelation::Unknown;
    };
    match candidate.cmp(&current) {
        std::cmp::Ordering::Equal => VersionRelation::Current,
        std::cmp::Ordering::Greater => VersionRelation::Newer,
        std::cmp::Ordering::Less => VersionRelation::Older,
    }
}

/// Relation of the bundled candidate to the currently bound
/// version (`Newer` means the bundle is ahead of what is running).
/// Either side missing or unparsable stays `Unknown`: drift is
/// only ever claimed from two known versions.
pub fn bundled_relation(current: Option<&str>, bundled: Option<&str>) -> VersionRelation {
    match (current, bundled) {
        (Some(current), Some(bundled)) => version_relation(current, bundled),
        _ => VersionRelation::Unknown,
    }
}

/// Find the release checksum asset: sha256 sums files first
/// (case-insensitive substring, covering `*_SHA256SUMS.txt`),
/// then checksum files (`checksums.txt`). Deterministic:
/// lexicographically first name within the winning class.
pub fn find_checksum_asset(assets: &[AssetInfo]) -> Option<AssetInfo> {
    let text_assets: Vec<&AssetInfo> = assets
        .iter()
        .filter(|asset| asset.name.to_lowercase().ends_with(".txt"))
        .collect();
    let class_of = |name: &str| {
        let lowered = name.to_lowercase();
        if lowered.contains("sha256sums") {
            0
        } else if lowered.contains("sha256") {
            1
        } else if lowered.contains("checksum") {
            2
        } else {
            u8::MAX
        }
    };
    text_assets
        .into_iter()
        .filter(|asset| class_of(&asset.name) != u8::MAX)
        .min_by(|left, right| {
            class_of(&left.name)
                .cmp(&class_of(&right.name))
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        })
        .cloned()
}

/// Lookup of one asset in a checksum file's text.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum ChecksumLookup {
    Found(String),
    /// The asset appears with conflicting hashes.
    Conflict,
    /// No usable entry for the asset.
    Missing,
}

/// Parse `hash  filename` lines (tolerating a leading `*` on the
/// filename) and look up `asset_name` by basename. Duplicate
/// entries with different hashes are a conflict; identical
/// duplicates are one entry.
pub fn lookup_checksum(text: &str, asset_name: &str) -> ChecksumLookup {
    let wanted = basename(asset_name).to_lowercase();
    let mut found: Option<String> = None;
    for line in text.lines() {
        // Split once after the hash: filenames may contain spaces.
        let Some((hash, remainder)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let file_name = remainder.trim_start_matches([' ', '\t', '*']);
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let candidate = basename(file_name.trim()).to_lowercase();
        if candidate != wanted {
            continue;
        }
        let lowered = hash.to_lowercase();
        match &found {
            None => found = Some(lowered),
            Some(existing) if *existing != lowered => return ChecksumLookup::Conflict,
            Some(_) => {}
        }
    }
    match found {
        Some(hash) => ChecksumLookup::Found(hash),
        None => ChecksumLookup::Missing,
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}
