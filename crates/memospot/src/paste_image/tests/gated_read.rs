use super::super::*;
use super::support::*;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn preferred_target_wins_and_empty_targets_fall_through() {
    // GIVEN a gated state and PNG and JPEG targets both yielding bytes
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[
            ("image/png", ContentsRead::Bytes(png_bytes())),
            ("image/jpeg", ContentsRead::Bytes(jpeg_bytes())),
        ],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the PNG payload wins
    let (result, calls) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(Some(png_payload())));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend.accesses(), vec!["image/png"]);

    // GIVEN an empty PNG target with JPEG bytes behind it
    let backend = FakeBackend::with(
        &[
            ("image/png", ContentsRead::Missing),
            ("image/jpeg", ContentsRead::Bytes(jpeg_bytes())),
        ],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the JPEG payload attaches
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(Some(jpeg_payload())));
    assert_eq!(backend.accesses(), vec!["image/png", "image/jpeg"]);
}

#[tokio::test]
async fn sniffed_type_wins_and_failures_drop_the_read() {
    // GIVEN a gated state and a PNG target returning JPEG bytes
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(jpeg_bytes()))],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the detected JPEG payload attaches
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(Some(jpeg_payload())));

    // GIVEN a target returning undetectable bytes
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(vec![1, 2, 3, 4]))],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the image drops quietly
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(None));

    // GIVEN an oversize target
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Oversize)],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the image drops without fallback
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(None));
    assert_eq!(backend.accesses(), vec!["image/png"]);
}

#[test]
fn target_bytes_classify_to_missing_oversize_or_image() {
    // GIVEN the target classifier
    // WHEN bytes are empty, over-cap, or well-formed
    // THEN empty falls through, over-cap drops, and the rest attaches
    assert_eq!(classify_contents(&[]), ContentsRead::Missing);
    assert_eq!(
        classify_contents(&vec![0; (MAX_IMAGE_BYTES + 1) as usize]),
        ContentsRead::Oversize
    );
    assert_eq!(
        classify_contents(&png_bytes()),
        ContentsRead::Bytes(png_bytes())
    );
}

#[tokio::test]
async fn rejected_stale_request_never_constructs_or_touches_the_clipboard() {
    // GIVEN a stored token and a request older than the freshness window
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );
    let mut request = request_for(&webview_url);
    request.paste_at_ms = request.now_ms - FRESHNESS_MAX_MS - 1;

    // WHEN the gated read runs THEN it rejects before any backend exists
    let (result, calls) = run_gated(&backend, &state, &request).await;
    assert_eq!(result, Err(Reject::Stale));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(backend.accesses().is_empty());
}

#[tokio::test]
async fn rejected_nonce_never_constructs_or_touches_the_clipboard() {
    // GIVEN a stored token and a mismatched well-formed nonce
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );
    let wrong_nonce = "f".repeat(32);
    let mut request = request_for(&webview_url);
    request.nonce = &wrong_nonce;

    // WHEN the gated read runs THEN it rejects before any backend exists
    let (result, calls) = run_gated(&backend, &state, &request).await;
    assert_eq!(result, Err(Reject::NonceMismatch));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(backend.accesses().is_empty());

    // GIVEN no stored token for the webview
    let state = PasteImageState::default();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN the missing token rejects it the same way
    let (result, calls) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Err(Reject::MissingToken));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(backend.accesses().is_empty());
}

#[tokio::test]
async fn overlapping_request_is_rejected_before_any_backend_exists() {
    // GIVEN a held single-flight claim for the webview
    let state = gated_state();
    let _held = state.try_acquire("main").expect("claim should hold");
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );

    // WHEN a valid request arrives THEN overlap rejects it without a backend
    let (result, calls) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Err(Reject::Overlap));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(backend.accesses().is_empty());

    // AND a stale request still reports its gate reason first
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );
    let mut stale = request_for(&webview_url);
    stale.paste_at_ms = stale.now_ms - FRESHNESS_MAX_MS - 1;
    let (result, calls) = run_gated(&backend, &state, &stale).await;
    assert_eq!(result, Err(Reject::Stale));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(backend.accesses().is_empty());
}

#[tokio::test]
async fn accepted_request_reads_and_encodes_through_the_gated_seam() {
    // GIVEN a stored token and a PNG clipboard
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );

    // WHEN the gated read runs THEN exactly one backend reads exactly one target
    let (result, calls) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(Some(png_payload())));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend.accesses(), vec!["image/png"]);
}

#[tokio::test]
async fn failed_targets_reach_the_fallback() {
    // GIVEN a gated state with no MIME target yielding bytes but a valid fallback
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(&[], FallbackRead::Bytes(png_bytes()));

    // WHEN the gated read runs THEN exactly one fallback PNG attaches
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(Some(png_payload())));
    assert_eq!(
        backend.accesses(),
        vec!["image/png", "image/jpeg", "image/webp", "fallback"]
    );

    // GIVEN nothing anywhere THEN the read yields nothing
    let backend = FakeBackend::with(&[], FallbackRead::Missing);
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(None));

    // GIVEN an oversize fallback THEN the whole read drops quietly
    let backend = FakeBackend::with(&[], FallbackRead::Oversize);
    let (result, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(None));
    assert_eq!(
        backend.accesses(),
        vec!["image/png", "image/jpeg", "image/webp", "fallback"]
    );
}

#[tokio::test]
async fn sequential_reads_release_the_single_flight_slot() {
    // GIVEN a gated state whose clipboard changes between reads
    let state = gated_state();
    let webview_url = runtime_url();
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(png_bytes()))],
        FallbackRead::Missing,
    );

    // WHEN two gated reads run in sequence
    let (first, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    let backend = FakeBackend::with(
        &[("image/png", ContentsRead::Bytes(jpeg_bytes()))],
        FallbackRead::Missing,
    );
    let (second, _) = run_gated(&backend, &state, &request_for(&webview_url)).await;

    // THEN both succeed and the second reflects the current clipboard
    assert_eq!(first, Ok(Some(png_payload())));
    assert_eq!(second, Ok(Some(jpeg_payload())));
}

#[tokio::test(start_paused = true)]
async fn slow_read_times_out_as_quiet_no_op() {
    // GIVEN a gated state and a backend whose read never answers
    let state = gated_state();
    let webview_url = runtime_url();
    let mut backend = FakeBackend::with(&[], FallbackRead::Missing);
    backend.hangs = true;

    // WHEN the gated read runs THEN the budget expires into a quiet no-op
    let (result, calls) = run_gated(&backend, &state, &request_for(&webview_url)).await;
    assert_eq!(result, Ok(None));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(backend.accesses(), vec!["image/png"]);
}
