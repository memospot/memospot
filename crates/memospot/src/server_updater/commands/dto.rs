//! Data-transfer types for the server-updater commands,
//! shared by command results and the state snapshot event.

use crate::paired_backup::BinaryOrigin;
use crate::server_updater::commit::Blocker;
use crate::server_updater::github::AssetInfo;
use crate::server_updater::journal::JournalPhase;
use crate::server_updater::release::VersionRelation;
use crate::server_updater::session::SessionState;
use crate::whole_server::VersionSource;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

impl From<Blocker> for DisabledReason {
    fn from(blocker: Blocker) -> Self {
        match blocker {
            Blocker::BinaryPathSet => Self::BinaryPathSet,
            Blocker::RemoteTarget => Self::RemoteTarget,
            Blocker::RecoveryRequired => Self::RecoveryRequired,
        }
    }
}

/// Why install/rollback is disabled right now, mirrored from the
/// commit blockers so the screen enumerates reasons.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DisabledReason {
    BinaryPathSet,
    RemoteTarget,
    RecoveryRequired,
}

/// Journal presence for the recovery banner.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalSummary {
    pub phase: Option<JournalPhase>,
    pub backup_id: String,
    pub target_tag: String,
    pub port: u16,
    pub corrupt: bool,
}

/// The currently bound server as the updater screen shows it.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentServerInfo {
    pub target_kind: String,
    pub version: Option<String>,
    pub version_source: VersionSource,
    pub binary_origin: BinaryOrigin,
    pub broken_override: bool,
    pub binary_path_set: bool,
    pub demo_mode: bool,
    /// The Memos version bundled with this Memospot build, baked
    /// at build time; `None` on builds made without a downloaded
    /// bundled binary.
    pub bundled_version: Option<String>,
    /// Relation of the bundled version to the bound version:
    /// `Newer` = bundle ahead (user behind), `Older` = user ahead
    /// of the bundle, `Unknown` unless both versions are known
    /// and the bound target is managed.
    pub bundled_relation: VersionRelation,
}

/// Persisted updater preferences for the selected source.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdaterPreferences {
    pub source: String,
    pub glob_override: Option<String>,
}

/// Latest paired backup summary for the manual-rollback card.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    pub backup_id: String,
    pub created_at: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub restorable: bool,
}

/// Everything the updater screen renders on mount/focus.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdaterState {
    pub disabled_reason: Option<DisabledReason>,
    pub recovery_required: bool,
    pub journal: Option<JournalSummary>,
    pub current: CurrentServerInfo,
    pub preferences: ServerUpdaterPreferences,
    pub latest_backup: Option<BackupSummary>,
    pub active_operation: Option<SessionState>,
}

/// One release row with its relation to the running version.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseListEntry {
    pub tag: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub relation: VersionRelation,
}

/// One paginated release-list response.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseListPage {
    pub releases: Vec<ReleaseListEntry>,
    pub page: u32,
}

/// Asset resolution for one release: zero matches (the screen
/// lists every asset from the release it already holds), one
/// match, or several for the picker.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveAssetResult {
    pub pattern_used: Option<String>,
    pub matches: Vec<AssetInfo>,
    /// Every asset of the release, for the zero-match error list.
    pub available_assets: Vec<AssetInfo>,
}
