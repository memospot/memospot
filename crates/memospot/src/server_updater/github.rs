//! GitHub release access for the server updater.
//!
//! One operation-granular port (`list_releases`, `fetch_release`,
//! `download`) with a production reqwest adapter over the
//! `tauri_plugin_http` client and scripted fakes in tests. Wire
//! parsing, pagination headers, and typed HTTP failures (rate
//! limit with remaining/reset, not-found, network) live behind the
//! seam; asset matching stays in [`super::release`].

use super::release::ReleaseSource;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tauri_plugin_http::reqwest;
use ts_rs::TS;

/// One downloadable asset of a release.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetInfo {
    pub name: String,
    pub size: u64,
    pub download_url: String,
}

/// One release as listed from the GitHub REST API.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInfo {
    pub tag: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<AssetInfo>,
}

/// GitHub wire shape of one asset; mapped into [`AssetInfo`] at
/// the port seam so wire renames never leak into the DTOs.
#[derive(Debug, PartialEq, Eq, Clone, Deserialize)]
pub(crate) struct GitHubAsset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
}

impl From<GitHubAsset> for AssetInfo {
    fn from(wire: GitHubAsset) -> Self {
        Self {
            name: wire.name,
            size: wire.size,
            download_url: wire.browser_download_url,
        }
    }
}

/// GitHub wire shape of one release.
#[derive(Debug, PartialEq, Eq, Clone, Deserialize)]
pub(crate) struct GitHubRelease {
    pub tag_name: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

impl From<GitHubRelease> for ReleaseInfo {
    fn from(wire: GitHubRelease) -> Self {
        Self {
            tag: wire.tag_name,
            published_at: wire.published_at,
            prerelease: wire.prerelease,
            assets: wire.assets.into_iter().map(AssetInfo::from).collect(),
        }
    }
}

/// Downloads report `(received_bytes, total_bytes)`; total is the
/// release-advertised size when the response carries no length.
pub(crate) type ProgressFn = Arc<dyn Fn(u64, u64) + Send + Sync>;
/// Cancellation probe polled between download chunks.
pub(crate) type CancelFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Why a GitHub operation failed. Typed so the screen can show the
/// rate-limit budget instead of a bare status code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubError {
    /// 403/429: unauthenticated quota exhausted (or abused).
    RateLimited {
        remaining: u64,
        reset_unix: Option<i64>,
        status: u16,
    },
    /// The repository, release, or asset does not exist.
    NotFound,
    /// Any other non-success HTTP status.
    Http { status: u16 },
    /// Transport failure (DNS, connect, reset).
    Network(String),
    /// The response body was not the expected JSON shape.
    Malformed(String),
    /// A single chunk stalled past the stall timeout.
    StallTimeout,
    /// The caller cancelled between chunks.
    Cancelled,
    /// Local staging write failed.
    Io { path: PathBuf, error: String },
}

impl std::fmt::Display for GitHubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited {
                remaining,
                reset_unix,
                status,
            } => {
                let reset = match reset_unix {
                    Some(ts) => jiff::Timestamp::from_second(*ts)
                        .map(|stamp| stamp.to_string())
                        .unwrap_or_else(|_| ts.to_string()),
                    None => "unknown".to_string(),
                };
                write!(
                    f,
                    "GitHub rate limit (status {status}, {remaining} requests remaining, reset at {reset})"
                )
            }
            Self::NotFound => write!(f, "GitHub resource not found"),
            Self::Http { status } => write!(f, "GitHub responded with status {status}"),
            Self::Network(error) => write!(f, "GitHub request failed: {error}"),
            Self::Malformed(error) => write!(f, "GitHub response was malformed: {error}"),
            Self::StallTimeout => write!(f, "download stalled"),
            Self::Cancelled => write!(f, "download cancelled"),
            Self::Io { path, error } => {
                write!(f, "failed to write {}: {error}", path.display())
            }
        }
    }
}

impl std::error::Error for GitHubError {}

pub(crate) type GitHubFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, GitHubError>> + Send + 'a>>;

/// Release listing, release fetch, and asset download behind one
/// seam. Production is [`ProductionGitHub`]; tests script answers
/// at this system boundary (network) while every other transition
/// runs for real.
pub(crate) trait GitHubPort: Send + Sync {
    fn list_releases<'a>(
        &'a self,
        source: &'a ReleaseSource,
        page: u32,
    ) -> GitHubFuture<'a, Vec<ReleaseInfo>>;

    fn fetch_release<'a>(
        &'a self,
        source: &'a ReleaseSource,
        tag: &'a str,
    ) -> GitHubFuture<'a, ReleaseInfo>;

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        expected_size: u64,
        progress: ProgressFn,
        is_cancelled: CancelFn,
    ) -> GitHubFuture<'a, u64>;
}

const API_BASE: &str = "https://api.github.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(20);
const PER_PAGE: u32 = 30;

/// Production [`GitHubPort`] over the shared plugin reqwest client.
pub(crate) struct ProductionGitHub {
    client: reqwest::Client,
}

impl ProductionGitHub {
    pub(crate) fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }

    fn api_request(&self, url: String) -> reqwest::RequestBuilder {
        self.client
            .get(url)
            .header("User-Agent", "Memospot")
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .timeout(REQUEST_TIMEOUT)
    }

    async fn status_error(&self, response: &reqwest::Response) -> GitHubError {
        let status = response.status().as_u16();
        match status {
            403 | 429 => {
                let header = |name: &str| {
                    response
                        .headers()
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<i64>().ok())
                };
                GitHubError::RateLimited {
                    remaining: header("x-ratelimit-remaining").unwrap_or(0).max(0) as u64,
                    reset_unix: header("x-ratelimit-reset"),
                    status,
                }
            }
            404 => GitHubError::NotFound,
            _ => GitHubError::Http { status },
        }
    }

    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: String,
    ) -> Result<T, GitHubError> {
        let response = self
            .api_request(url)
            .send()
            .await
            .map_err(|error| GitHubError::Network(error.to_string()))?;
        if !response.status().is_success() {
            return Err(self.status_error(&response).await);
        }
        response
            .json::<T>()
            .await
            .map_err(|error| GitHubError::Malformed(error.to_string()))
    }
}

impl Default for ProductionGitHub {
    fn default() -> Self {
        Self::new()
    }
}

impl GitHubPort for ProductionGitHub {
    fn list_releases<'a>(
        &'a self,
        source: &'a ReleaseSource,
        page: u32,
    ) -> GitHubFuture<'a, Vec<ReleaseInfo>> {
        Box::pin(async move {
            let page = page.max(1);
            let url = format!(
                "{API_BASE}/repos/{}/{}/releases?per_page={PER_PAGE}&page={page}",
                encode_segment(&source.owner),
                encode_segment(&source.repo),
            );
            let wire: Vec<GitHubRelease> = self.get_json(url).await?;
            Ok(wire.into_iter().map(ReleaseInfo::from).collect())
        })
    }

    fn fetch_release<'a>(
        &'a self,
        source: &'a ReleaseSource,
        tag: &'a str,
    ) -> GitHubFuture<'a, ReleaseInfo> {
        Box::pin(async move {
            let url = format!(
                "{API_BASE}/repos/{}/{}/releases/tags/{}",
                encode_segment(&source.owner),
                encode_segment(&source.repo),
                encode_segment(tag),
            );
            let wire: GitHubRelease = self.get_json(url).await?;
            Ok(ReleaseInfo::from(wire))
        })
    }

    fn download<'a>(
        &'a self,
        url: &'a str,
        dest: &'a Path,
        expected_size: u64,
        progress: ProgressFn,
        is_cancelled: CancelFn,
    ) -> GitHubFuture<'a, u64> {
        Box::pin(async move {
            // Header wait is bounded and cancellation-aware: a
            // stalled response must not hold the operation lock
            // (and shutdown behind it) forever.
            let send = self.client.get(url).header("User-Agent", "Memospot").send();
            tokio::pin!(send);
            let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
            let mut response = loop {
                tokio::select! {
                    biased;
                    result = &mut send => {
                        break result.map_err(|error| GitHubError::Network(error.to_string()))?;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {
                        if is_cancelled() {
                            return Err(GitHubError::Cancelled);
                        }
                        if tokio::time::Instant::now() >= deadline {
                            return Err(GitHubError::Network(
                                "timed out waiting for the download response".to_string(),
                            ));
                        }
                    }
                }
            };
            if !response.status().is_success() {
                let status = response.status().as_u16();
                return Err(if status == 404 {
                    GitHubError::NotFound
                } else {
                    GitHubError::Http { status }
                });
            }
            let total = response.content_length().unwrap_or(expected_size);
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|error| GitHubError::Io {
                        path: parent.to_path_buf(),
                        error: error.to_string(),
                    })?;
            }
            let mut file =
                tokio::fs::File::create(dest)
                    .await
                    .map_err(|error| GitHubError::Io {
                        path: dest.to_path_buf(),
                        error: error.to_string(),
                    })?;
            let mut received: u64 = 0;
            loop {
                if is_cancelled() {
                    return Err(GitHubError::Cancelled);
                }
                // Cancel wakes a stalled chunk wait immediately
                // (the header wait's pattern), instead of only
                // surfacing at the next chunk or the stall timeout.
                let chunk_fut = response.chunk();
                tokio::pin!(chunk_fut);
                let stall_deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
                let chunk = loop {
                    tokio::select! {
                        biased;
                        result = &mut chunk_fut => {
                            break result.map_err(|error| GitHubError::Network(error.to_string()))?;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(100)) => {
                            if is_cancelled() {
                                return Err(GitHubError::Cancelled);
                            }
                            if tokio::time::Instant::now() >= stall_deadline {
                                return Err(GitHubError::StallTimeout);
                            }
                        }
                    }
                };
                let Some(bytes) = chunk else {
                    break;
                };
                use tokio::io::AsyncWriteExt;
                file.write_all(&bytes)
                    .await
                    .map_err(|error| GitHubError::Io {
                        path: dest.to_path_buf(),
                        error: error.to_string(),
                    })?;
                received += bytes.len() as u64;
                // Hard streamed-byte bound: the advertised size
                // when known, else a generous absolute ceiling.
                // A hostile or broken source cannot fill the
                // disk by streaming past either.
                let limit = if expected_size > 0 {
                    expected_size
                } else {
                    512 * 1024 * 1024
                };
                if received > limit {
                    return Err(GitHubError::Network(format!(
                        "download exceeds size limit ({received} > {limit} bytes)"
                    )));
                }
                progress(received, total);
            }
            use tokio::io::AsyncWriteExt;
            file.flush().await.map_err(|error| GitHubError::Io {
                path: dest.to_path_buf(),
                error: error.to_string(),
            })?;
            if expected_size > 0 && received != expected_size {
                return Err(GitHubError::Network(format!(
                    "download incomplete: received {received} of {expected_size} bytes"
                )));
            }
            Ok(received)
        })
    }
}

/// Percent-encode one URL path segment (owner, repo, or tag).
/// Unreserved characters pass through; validated segments are
/// already unreserved, so this is defense in depth.
fn encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}
