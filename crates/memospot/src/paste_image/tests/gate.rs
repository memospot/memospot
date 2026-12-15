use super::super::*;
use super::support::*;

#[test]
fn fresh_matching_request_is_allowed() {
    // GIVEN a loopback runtime with matching origins and nonce
    let input = passing_input();

    // WHEN the gate runs THEN it allows the read
    assert!(check_request_allowed(&input).is_ok());
}

#[test]
fn freshness_window_bounds_are_inclusive() {
    // GIVEN the freshness window [-200, 2000] on age (now - paste_at)
    // WHEN requests sit exactly on the bounds THEN they pass
    let mut input = passing_input();
    input.paste_at_ms = input.now_ms - FRESHNESS_MAX_MS;
    assert!(check_request_allowed(&input).is_ok());
    input.paste_at_ms = input.now_ms - FRESHNESS_MIN_MS;
    assert!(check_request_allowed(&input).is_ok());

    // AND requests one millisecond outside either bound fail
    input.paste_at_ms = input.now_ms - FRESHNESS_MAX_MS - 1;
    assert_eq!(check_request_allowed(&input), Err(Reject::Stale));
    input.paste_at_ms = input.now_ms - FRESHNESS_MIN_MS + 1;
    assert_eq!(check_request_allowed(&input), Err(Reject::Future));
}

#[test]
fn mismatched_webview_origin_is_rejected() {
    // GIVEN a webview on another host
    // WHEN the gate runs THEN the webview mismatch rejects first
    let result = gated(
        "http://localhost:5230/",
        "http://127.0.0.1:5230/",
        Some("http://127.0.0.1:5230/"),
        1_000,
        1_000,
        Some(NONCE.to_string()),
        NONCE,
    );
    assert_eq!(result.unwrap_err(), Reject::WebviewOriginMismatch);
}

#[test]
fn mismatched_request_origin_is_rejected() {
    // GIVEN a request origin differing from the webview origin
    // WHEN the header is parsed THEN the mismatch rejects
    let webview: Url = "http://localhost:5230/".parse().expect("webview URL");
    let result = parse_request_origin(Some("http://127.0.0.1:5230/"), &webview);
    assert_eq!(result.unwrap_err(), Reject::RequestOriginMismatch);
}

#[test]
fn missing_opaque_and_unparseable_origins_fail_closed() {
    // GIVEN a loopback webview
    let webview: Url = "http://localhost:5230/".parse().expect("webview URL");

    // WHEN the header is missing, opaque, or unparseable
    // THEN each fails closed with its own reason
    assert_eq!(
        parse_request_origin(None, &webview).unwrap_err(),
        Reject::MissingOrigin
    );
    assert_eq!(
        parse_request_origin(Some("null"), &webview).unwrap_err(),
        Reject::OpaqueOrigin
    );
    assert_eq!(
        parse_request_origin(Some("not a url"), &webview).unwrap_err(),
        Reject::UnparseableOrigin
    );
    assert_eq!(
        parse_request_origin(Some("tauri://localhost"), &webview).unwrap_err(),
        Reject::OpaqueOrigin
    );
}

#[test]
fn loopback_alias_and_scheme_mismatches_are_rejected() {
    // GIVEN a localhost runtime
    // WHEN the webview uses the 127.0.0.1 alias or plain-http scheme
    // THEN the origin match fails because aliases stay distinct
    let header = Some("http://127.0.0.1:5230/");
    assert_eq!(
        gated(
            "http://localhost:5230/",
            "http://127.0.0.1:5230/",
            header,
            1_000,
            1_000,
            Some(NONCE.to_string()),
            NONCE,
        )
        .unwrap_err(),
        Reject::WebviewOriginMismatch
    );
    let header = Some("http://localhost:5230/");
    assert_eq!(
        gated(
            "https://localhost:5230/",
            "http://localhost:5230/",
            header,
            1_000,
            1_000,
            Some(NONCE.to_string()),
            NONCE,
        )
        .unwrap_err(),
        Reject::WebviewOriginMismatch
    );
}

#[test]
fn plain_http_remote_is_ineligible_while_https_and_loopback_pass() {
    // GIVEN the eligibility rule (https anywhere, http only on loopback)
    let https: Url = "https://memos.example:8443/".parse().expect("https URL");
    let loopback: Url = "http://localhost:5230/".parse().expect("loopback URL");
    let remote: Url = "http://192.168.1.2:5230/".parse().expect("remote URL");

    // WHEN origins are classified THEN https and loopback pass, remote fails
    assert!(eligible_origin(&https.origin()));
    assert!(eligible_origin(&loopback.origin()));
    assert!(!eligible_origin(&remote.origin()));

    // AND a plain-HTTP remote runtime rejects at the gate
    let result = gated(
        "http://192.168.1.2:5230/",
        "http://192.168.1.2:5230/",
        Some("http://192.168.1.2:5230/"),
        1_000,
        1_000,
        Some(NONCE.to_string()),
        NONCE,
    );
    assert_eq!(result.unwrap_err(), Reject::IneligibleOrigin);
}

#[test]
fn malformed_mismatched_and_missing_nonces_are_rejected() {
    // GIVEN a gated request helper with a stored token
    let stored = Some(NONCE.to_string());

    // WHEN the provided nonce is malformed, mismatched, or missing
    // THEN each fails with its own reason and no clipboard access follows
    let malformed = gated(
        "http://localhost:5230/",
        "http://localhost:5230/",
        Some("http://localhost:5230/"),
        1_000,
        1_000,
        stored.clone(),
        "not-hex!",
    );
    assert_eq!(malformed.unwrap_err(), Reject::MalformedNonce);

    let mismatched = gated(
        "http://localhost:5230/",
        "http://localhost:5230/",
        Some("http://localhost:5230/"),
        1_000,
        1_000,
        stored,
        &"f".repeat(32),
    );
    assert_eq!(mismatched.unwrap_err(), Reject::NonceMismatch);

    let missing = gated(
        "http://localhost:5230/",
        "http://localhost:5230/",
        Some("http://localhost:5230/"),
        1_000,
        1_000,
        None,
        NONCE,
    );
    assert_eq!(missing.unwrap_err(), Reject::MissingToken);
}
