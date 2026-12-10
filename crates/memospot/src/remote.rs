//! Remote Memos server URL resolution.
//!
//! This module owns remote URL parsing, normalization, redaction, error
//! classification, and the startup server-target decision. It performs no I/O.

use config::Config;
use serde::{Deserialize, Serialize};
use strum::IntoStaticStr;
use ts_rs::TS;
use url::Url;

/// Why a configured remote URL cannot be used.
#[derive(TS, Debug, PartialEq, Eq, Clone, Copy, Serialize, Deserialize, IntoStaticStr)]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "camelCase")]
pub enum RemoteUrlErrorKind {
    MissingScheme,
    UnsupportedScheme,
    MissingHost,
    CredentialsNotAllowed,
    QueryOrFragmentNotAllowed,
    Invalid,
}

impl RemoteUrlErrorKind {
    /// Stable code for IPC and logs. Never contains user input.
    pub fn as_code(self) -> &'static str {
        self.into()
    }

    /// Static, user-independent description for logs.
    pub fn detail(self) -> &'static str {
        match self {
            Self::MissingScheme => "remote URL must start with http:// or https://",
            Self::UnsupportedScheme => "only http and https remote URLs are supported",
            Self::MissingHost => "remote URL has no host",
            Self::CredentialsNotAllowed => "remote URL must not contain credentials",
            Self::QueryOrFragmentNotAllowed => {
                "remote URL must not contain a query or fragment"
            }
            Self::Invalid => "remote URL is invalid",
        }
    }
}

/// A remote URL validation failure.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct RemoteUrlError {
    pub kind: RemoteUrlErrorKind,
    /// Static per-kind description. Never contains the raw input.
    pub detail: &'static str,
}

impl RemoteUrlError {
    fn new(kind: RemoteUrlErrorKind) -> Self {
        Self {
            kind,
            detail: kind.detail(),
        }
    }
}

impl std::fmt::Display for RemoteUrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.detail)
    }
}

impl std::error::Error for RemoteUrlError {}

/// Resolve the startup server target from configuration.
///
/// Remote mode is used only when explicitly enabled and the URL is non-empty.
/// A URL that matches the managed localhost address resolves to
/// [`ServerTarget::Managed`], preserving the existing mode rule.
pub fn resolve_server_target(config: &Config, effective_port: u16) -> ServerTarget {
    let remote = &config.memospot.remote;
    let managed_url = format!("http://localhost:{effective_port}/");

    let Some(raw) = remote
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return ServerTarget::Managed { url: managed_url };
    };

    if remote.enabled != Some(true) {
        return ServerTarget::Managed { url: managed_url };
    }

    match parse_remote_url(raw) {
        Ok(url)
            if url.scheme() == "http"
                && url.host_str() == Some("localhost")
                && url.port_or_known_default() == Some(effective_port)
                && url.path() == "/" =>
        {
            ServerTarget::Managed { url: managed_url }
        }
        Ok(url) => ServerTarget::Remote {
            url: url.to_string(),
        },
        Err(error) => ServerTarget::Invalid {
            display: safe_display(raw),
            reason: error.kind,
        },
    }
}

/// Parse and normalize a remote server base URL.
///
/// The URL must use an explicit `http` or `https` scheme with `://`, a
/// non-empty authority, and a non-empty host. Credentials, query strings, and
/// fragments are rejected. A path prefix is preserved and the path is forced
/// to end with `/` so endpoint joins stay relative to the configured base.
pub fn parse_remote_url(raw: &str) -> Result<Url, RemoteUrlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::Invalid));
    }

    let Some(scheme_end) = trimmed.find(':') else {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::MissingScheme));
    };
    let scheme = &trimmed[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        let kind = if trimmed.contains("://") {
            RemoteUrlErrorKind::UnsupportedScheme
        } else {
            RemoteUrlErrorKind::MissingScheme
        };
        return Err(RemoteUrlError::new(kind));
    }

    let after_scheme = &trimmed[scheme_end + 1..];
    if !after_scheme.starts_with("//") {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::MissingScheme));
    }
    let authority = &after_scheme[2..];
    if authority.is_empty()
        || authority.starts_with('/')
        || authority.starts_with('?')
        || authority.starts_with('#')
    {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::MissingHost));
    }
    let authority_end = authority.find(['/', '?', '#']).unwrap_or(authority.len());
    if authority[..authority_end].contains('@') {
        return Err(RemoteUrlError::new(
            RemoteUrlErrorKind::CredentialsNotAllowed,
        ));
    }

    let mut url =
        Url::parse(trimmed).map_err(|_| RemoteUrlError::new(RemoteUrlErrorKind::Invalid))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::UnsupportedScheme));
    }
    if url.host_str().unwrap_or_default().is_empty() {
        return Err(RemoteUrlError::new(RemoteUrlErrorKind::MissingHost));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RemoteUrlError::new(
            RemoteUrlErrorKind::CredentialsNotAllowed,
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(RemoteUrlError::new(
            RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
        ));
    }

    if !url.path().ends_with('/') {
        let normalized = format!("{}/", url.as_str());
        url = Url::parse(&normalized)
            .map_err(|_| RemoteUrlError::new(RemoteUrlErrorKind::Invalid))?;
    }
    Ok(url)
}

/// Derived normalization result for a configured remote URL.
///
/// This is the single result the frontend consumes at the IPC seam. A valid
/// result carries the normalized URL (empty for the managed server); an
/// invalid result carries only the stable rejection kind, never user input.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RemoteUrlResult {
    Valid { url: String },
    Invalid { reason: RemoteUrlErrorKind },
}

/// Normalize a remote URL into the result shared with the frontend.
///
/// An empty value after trimming is valid with an empty URL: it selects the
/// managed server. Any other value follows [`parse_remote_url`].
pub fn normalize_remote_url(raw: &str) -> RemoteUrlResult {
    if raw.trim().is_empty() {
        return RemoteUrlResult::Valid { url: String::new() };
    }
    match parse_remote_url(raw) {
        Ok(url) => RemoteUrlResult::Valid {
            url: url.to_string(),
        },
        Err(error) => RemoteUrlResult::Invalid { reason: error.kind },
    }
}

/// Return a display-safe form of a configured URL.
///
/// Any value that does not pass [`parse_remote_url`] becomes a fixed
/// placeholder. This includes lexical failures, hostless/opaque URLs,
/// credentials, and query/fragment components, so secrets never reach the
/// loader or logs.
pub fn safe_display(raw: &str) -> String {
    let Ok(url) = parse_remote_url(raw) else {
        return "<invalid URL>".to_string();
    };

    let mut display = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
    if let Some(port) = url.port() {
        display.push_str(&format!(":{port}"));
    }
    display.push_str(url.path());
    display
}

/// Validate the remote subtree when remote mode is enabled.
///
/// Disabled remote mode and an empty URL are valid; they resolve to the
/// managed server.
pub fn validate_remote_config(config: &Config) -> Result<(), RemoteUrlError> {
    let remote = &config.memospot.remote;
    if remote.enabled != Some(true) {
        return Ok(());
    }
    let Some(raw) = remote
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return Ok(());
    };
    parse_remote_url(raw).map(|_| ())
}

/// Validate a configuration transition without re-validating dormant fields.
///
/// When `remote.url` and `remote.enabled` are unchanged, unrelated settings
/// saves must succeed even if the stored URL is invalid. A transition that
/// touches either field is validated against the candidate.
pub fn validate_remote_transition(
    current: &Config,
    candidate: &Config,
) -> Result<(), RemoteUrlError> {
    let current_remote = &current.memospot.remote;
    let candidate_remote = &candidate.memospot.remote;
    if current_remote.url == candidate_remote.url
        && current_remote.enabled == candidate_remote.enabled
    {
        return Ok(());
    }
    validate_remote_config(candidate)
}

/// Runtime server target resolved at startup.
#[derive(TS, Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ServerTarget {
    Managed {
        url: String,
    },
    Remote {
        url: String,
    },
    Invalid {
        display: String,
        reason: RemoteUrlErrorKind,
    },
}

impl ServerTarget {
    /// URL of a usable target. `None` for an invalid target.
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Managed { url } | Self::Remote { url } => Some(url),
            Self::Invalid { .. } => None,
        }
    }

    pub fn is_managed(&self) -> bool {
        matches!(self, Self::Managed { .. })
    }

    pub fn is_invalid(&self) -> bool {
        matches!(self, Self::Invalid { .. })
    }

    /// Redacted display value for logs and the loader.
    pub fn display(&self) -> &str {
        match self {
            Self::Managed { url } | Self::Remote { url } => url,
            Self::Invalid { display, .. } => display,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote_config(enabled: bool, url: &str) -> Config {
        let mut config = Config::default();
        config.memospot.remote.enabled = Some(enabled);
        config.memospot.remote.url = Some(url.to_string());
        config
    }

    #[test]
    fn parse_accepts_http_https_ports_and_trailing_slashes() {
        // GIVEN valid remote URLs with different authority shapes
        let cases = [
            ("http://example.com", "http://example.com/"),
            ("https://example.com:8443", "https://example.com:8443/"),
            ("https://example.com/memos", "https://example.com/memos/"),
            ("https://example.com/memos/", "https://example.com/memos/"),
        ];

        // WHEN parsed THEN each URL is normalized with a trailing slash
        for (raw, expected) in cases {
            assert_eq!(parse_remote_url(raw).expect("valid URL").as_str(), expected);
        }
    }

    #[test]
    fn parse_rejects_missing_and_malformed_schemes() {
        // GIVEN URLs without a valid authority delimiter
        let cases = [
            ("192.168.1.5:5230", RemoteUrlErrorKind::MissingScheme),
            ("memos.example.com", RemoteUrlErrorKind::MissingScheme),
            ("http:example.com", RemoteUrlErrorKind::MissingScheme),
            ("http:/example.com", RemoteUrlErrorKind::MissingScheme),
            ("http:///path", RemoteUrlErrorKind::MissingHost),
            ("ftp://example.com", RemoteUrlErrorKind::UnsupportedScheme),
            (
                "opaque:s3cr3t@example.com?token=x#f",
                RemoteUrlErrorKind::MissingScheme,
            ),
        ];

        // WHEN parsed THEN each is rejected with the expected stable kind
        for (raw, kind) in cases {
            assert_eq!(parse_remote_url(raw).expect_err("invalid URL").kind, kind);
        }
    }

    #[test]
    fn parse_rejects_credentials_query_and_fragment() {
        // GIVEN URLs carrying credentials or query/fragment components
        let cases = [
            (
                "https://user:pass@example.com/",
                RemoteUrlErrorKind::CredentialsNotAllowed,
            ),
            (
                "https://:@example.com/",
                RemoteUrlErrorKind::CredentialsNotAllowed,
            ),
            (
                "https://@example.com/",
                RemoteUrlErrorKind::CredentialsNotAllowed,
            ),
            (
                "https://example.com/?token=secret",
                RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
            ),
            (
                "https://example.com/#fragment",
                RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
            ),
            (
                "https://example.com/?",
                RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
            ),
            (
                "https://example.com/#",
                RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
            ),
        ];

        // WHEN parsed THEN each is rejected with the expected stable kind
        for (raw, kind) in cases {
            assert_eq!(parse_remote_url(raw).expect_err("invalid URL").kind, kind);
        }
    }

    #[test]
    fn normalize_remote_url_derives_the_shared_result() {
        // GIVEN empty, valid, and invalid remote URL values
        let cases = [
            ("  ", RemoteUrlResult::Valid { url: String::new() }),
            (
                "https://example.com/memos",
                RemoteUrlResult::Valid {
                    url: "https://example.com/memos/".into(),
                },
            ),
            (
                "192.168.1.5:5230",
                RemoteUrlResult::Invalid {
                    reason: RemoteUrlErrorKind::MissingScheme,
                },
            ),
            (
                "https://user:pass@example.com/",
                RemoteUrlResult::Invalid {
                    reason: RemoteUrlErrorKind::CredentialsNotAllowed,
                },
            ),
            (
                "https://example.com/?token=secret",
                RemoteUrlResult::Invalid {
                    reason: RemoteUrlErrorKind::QueryOrFragmentNotAllowed,
                },
            ),
        ];

        // WHEN normalized THEN each whole result matches the shared contract
        for (raw, expected) in cases {
            assert_eq!(normalize_remote_url(raw), expected);
        }
    }

    #[test]
    fn safe_display_fails_closed_and_never_leaks_secrets() {
        // GIVEN rejected inputs carrying secrets in different components
        let cases = [
            "opaque:s3cr3t@example.com?token=x#f",
            "https://user:pass@example.com/",
            "https://example.com/?token=secret",
            "https://example.com/#secret",
            "http:example.com",
        ];

        // WHEN displayed THEN only the fixed placeholder is returned
        for raw in cases {
            let display = safe_display(raw);
            assert_eq!(display, "<invalid URL>");
            assert!(!display.contains("secret"));
            assert!(!display.contains("pass"));
        }
    }

    #[test]
    fn resolve_disabled_or_empty_uses_managed_server() {
        // GIVEN remote disabled and empty remote URLs
        let disabled = remote_config(false, "https://example.com/");
        let empty = remote_config(true, "");

        // WHEN resolved THEN both use the managed localhost target
        assert_eq!(
            resolve_server_target(&disabled, 5230),
            ServerTarget::Managed {
                url: "http://localhost:5230/".into()
            }
        );
        assert_eq!(
            resolve_server_target(&empty, 5230),
            ServerTarget::Managed {
                url: "http://localhost:5230/".into()
            }
        );
    }

    #[test]
    fn resolve_valid_remote_and_managed_localhost() {
        // GIVEN a valid remote URL and a remote URL matching localhost
        let remote = remote_config(true, "https://example.com/memos");
        let localhost = remote_config(true, "http://localhost:5230");

        // WHEN resolved THEN the remote target is normalized
        assert_eq!(
            resolve_server_target(&remote, 5231),
            ServerTarget::Remote {
                url: "https://example.com/memos/".into()
            }
        );
        // AND the managed-localhost pattern keeps the managed target
        assert_eq!(
            resolve_server_target(&localhost, 5230),
            ServerTarget::Managed {
                url: "http://localhost:5230/".into()
            }
        );
    }

    #[test]
    fn resolve_invalid_remote_reports_redacted_invalid_target() {
        // GIVEN a remote URL with no scheme and a secret in the query
        let config = remote_config(true, "user:pass@example.com?token=secret");

        // WHEN resolved THEN the target is invalid and redacted
        assert_eq!(
            resolve_server_target(&config, 5230),
            ServerTarget::Invalid {
                display: "<invalid URL>".into(),
                reason: RemoteUrlErrorKind::MissingScheme,
            }
        );
    }

    #[test]
    fn validate_transition_skips_unchanged_remote_fields() {
        // GIVEN a stored invalid remote URL
        let current = remote_config(true, "not-a-url");
        let mut candidate = current.clone();
        candidate.memospot.window.theme = Some("dark".into());

        // WHEN only an unrelated field changes THEN the transition is allowed
        assert!(validate_remote_transition(&current, &candidate).is_ok());

        // AND disabling remote with the invalid URL stays recoverable
        let mut disabled = current.clone();
        disabled.memospot.remote.enabled = Some(false);
        assert!(validate_remote_transition(&current, &disabled).is_ok());

        // AND enabling or changing to an invalid URL is rejected
        assert!(
            validate_remote_transition(&current, &remote_config(true, "still-not-a-url"))
                .is_err()
        );
        assert!(validate_remote_transition(&remote_config(false, ""), &current).is_err());
    }

    #[test]
    fn validate_transition_allows_user_agent_only_edits() {
        // GIVEN an invalid stored URL with remote enabled
        let current = remote_config(true, "not-a-url");
        let mut candidate = current.clone();
        candidate.memospot.remote.user_agent = Some("custom".into());

        // WHEN only the user agent changes THEN the transition is allowed
        assert!(validate_remote_transition(&current, &candidate).is_ok());
    }
}
