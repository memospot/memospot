use crate::memos_api::{ping_api, query_version};

/// The readiness probe fails fast against a refused connection.
///
/// This is the [`None`] precondition of the version handoff: an
/// unreachable server yields `Err` here, so `wait_api_ready` keeps
/// polling until its timeout and then delivers [`None`]. The full
/// 15-second timeout path is deliberately not exercised in tests.
#[tokio::test]
async fn query_version_fails_against_refused_connection() {
    // GIVEN a port nothing listens on, so the probe is refused
    // immediately instead of timing out.
    let url = url::Url::parse("http://127.0.0.1:1/").expect("test URL");

    // WHEN the version is queried THEN the probe reports failure.
    let result = query_version(&url).await;

    // THEN the handoff precondition holds: no version to deliver.
    assert!(result.is_err());
}

#[tokio::test]
async fn ping_api_returns_false_against_refused_connection() {
    // GIVEN a port nothing listens on
    let url = url::Url::parse("http://127.0.0.1:1/").expect("test URL");

    // WHEN the API is pinged THEN it reports not ready without panicking
    assert!(!ping_api(&url, 1_000, "").await);
}
