#[cfg(test)]
mod tests;

use log::{debug, info, warn};
use tauri_plugin_http::reqwest;
use url::Url;

/// Query Memos version via API.
///
/// Supports:
///     - 26.10.0+ (api/instance/profile)
///     - v0.23.0+ (/api/v1/workspace)
///     - v0.26.0+ (/api/v1/instance)
pub async fn query_version(memos_url: &Url) -> Result<String, anyhow::Error> {
    const TIMEOUT_MS: u64 = 1_000;
    const ENDPOINTS: [&str; 3] = [
        "api/instance/profile",
        "api/v1/instance/profile",
        "api/v1/workspace/profile",
    ];

    let mut last_error = anyhow::anyhow!("failed to query server version via API");

    for endpoint in ENDPOINTS {
        let url = match memos_url.join(endpoint) {
            Ok(url) => url,
            Err(e) => {
                return Err(anyhow::anyhow!("failed to build server URL: {}", e));
            }
        };
        let client = reqwest::Client::new();
        let request = client
            .get(url)
            .header("User-Agent", "Memospot")
            .timeout(std::time::Duration::from_millis(TIMEOUT_MS))
            .send()
            .await;

        match request {
            Ok(response) => {
                if !response.status().is_success() {
                    let code = response.status();
                    last_error = anyhow::anyhow!("server responded with status code {code}");
                    continue;
                }
                let json = response
                    .json::<serde_json::Value>()
                    .await
                    .unwrap_or_default();
                let version = json
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                return Ok(version.to_string());
            }
            Err(e) => {
                last_error = e.into();
                continue;
            }
        }
    }
    Err(last_error)
}

/// Poll Memos server until the API responds.
///
/// Returns the queried server version, or [`None`] if the server never
/// became ready within the timeout.
pub async fn wait_api_ready(memos_url: &Url) -> Option<String> {
    const INTERVAL_MS: u64 = 100;
    const TIMEOUT_MS: u128 = 15_000;

    let mut version = String::new();
    let mut last_error = String::new();
    let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(INTERVAL_MS));

    let time_start = tokio::time::Instant::now();
    loop {
        if time_start.elapsed().as_millis() > TIMEOUT_MS {
            break;
        }
        interval.tick().await;
        match query_version(memos_url).await {
            Ok(v) => {
                version = v;
                break;
            }
            Err(e) => last_error = e.to_string(),
        }
    }

    if version.is_empty() {
        warn!(
            "failed to query server version via API: {last_error}. Giving up after {TIMEOUT_MS} ms."
        );
        return None;
    }
    info!(
        "API ready in <{} ms. Version: {}.",
        time_start.elapsed().as_millis(),
        version
    );
    Some(version)
}

/// Ping the Memos API to check if it is ready.
///
/// A valid URL that cannot be reached returns `false`; this function never
/// panics on URL input because the URL is already parsed.
pub async fn ping_api(memos_url: &Url, timeout_millis: u64, user_agent: &str) -> bool {
    let Ok(url) = memos_url.join("healthz") else {
        debug!("failed to build healthz URL from {memos_url}");
        return false;
    };

    let client = reqwest::Client::new();
    if let Ok(response) = client
        .get(url)
        .header("User-Agent", user_agent)
        .timeout(std::time::Duration::from_millis(if timeout_millis < 100 {
            1000
        } else {
            timeout_millis
        }))
        .send()
        .await
        && response.status().is_success()
        && let Ok(body) = response.text().await
        && body.starts_with("Service ready.")
    {
        return true;
    }

    false
}
