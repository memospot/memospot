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
fn local_intended_covers_managed_and_invalid_binary_only() {
    // GIVEN every target kind
    // WHEN classified THEN only managed and invalid-binary intend
    // the local server; remote and invalid URL never do
    assert!(
        ServerTarget::Managed {
            url: "http://localhost:5230/".into()
        }
        .is_local_intended()
    );
    assert!(
        ServerTarget::InvalidBinary {
            path: "/opt/memos".into()
        }
        .is_local_intended()
    );
    assert!(
        !ServerTarget::Remote {
            url: "https://example.com/".into()
        }
        .is_local_intended()
    );
    assert!(
        !ServerTarget::Invalid {
            display: "<invalid URL>".into(),
            reason: RemoteUrlErrorKind::MissingScheme,
        }
        .is_local_intended()
    );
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
        validate_remote_transition(&current, &remote_config(true, "still-not-a-url")).is_err()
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
