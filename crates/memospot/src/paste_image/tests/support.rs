//! Shared fixtures and fakes for the paste-image suites.

use super::super::*;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Fixed test fixture, not a secret: the page-load nonce is
/// defense-in-depth only (origin is the trust anchor) and is minted per
/// load in production via `Uuid::new_v4`; tests pin one value for
/// deterministic assertions.
pub(super) const NONCE: &str = "0123456789abcdef0123456789abcdef";

pub(super) fn runtime_url() -> Url {
    "http://localhost:5230/".parse().expect("runtime URL")
}

pub(super) fn passing_input() -> GateInput {
    let url = runtime_url();
    GateInput {
        runtime_url: RuntimeUrl(url.clone()),
        webview_url: WebviewUrl(url.clone()),
        request_origin: url.origin(),
        paste_at_ms: 1_000,
        now_ms: 1_000,
        expected_nonce: ExpectedNonce(NONCE.to_string()),
        provided_nonce: PageNonce(NONCE.to_string()),
    }
}

pub(super) fn gated(
    runtime: &str,
    webview: &str,
    header: Option<&str>,
    paste_at_ms: i64,
    now_ms: i64,
    expected: Option<String>,
    provided: &str,
) -> Result<GateInput, Reject> {
    let webview_url: Url = webview.parse().expect("webview URL");
    gate_request(
        runtime,
        &webview_url,
        header,
        paste_at_ms,
        now_ms,
        expected,
        provided,
    )
}

/// Fake clipboard recording every access for ordering assertions.
/// Clones share the access log, so a backend moved into the gated
/// factory stays observable after the read.
#[derive(Clone)]
pub(super) struct FakeBackend {
    accesses: Arc<Mutex<Vec<&'static str>>>,
    contents: HashMap<&'static str, ContentsRead>,
    fallback: FallbackRead,
    pub(super) hangs: bool,
}

impl FakeBackend {
    pub(super) fn with(
        contents: &[(&'static str, ContentsRead)],
        fallback: FallbackRead,
    ) -> Self {
        Self {
            accesses: Arc::new(Mutex::new(Vec::new())),
            contents: contents.iter().cloned().collect(),
            fallback,
            hangs: false,
        }
    }

    pub(super) fn accesses(&self) -> Vec<&'static str> {
        self.accesses.lock().expect("access lock poisoned").clone()
    }
}

impl ClipboardRead for FakeBackend {
    async fn read_contents(&self, target: &'static str) -> ContentsRead {
        self.accesses
            .lock()
            .expect("access lock poisoned")
            .push(target);
        if self.hangs {
            std::future::pending::<ContentsRead>().await
        } else {
            self.contents
                .get(target)
                .cloned()
                .unwrap_or(ContentsRead::Missing)
        }
    }

    async fn read_fallback_png(&self) -> FallbackRead {
        self.accesses
            .lock()
            .expect("access lock poisoned")
            .push("fallback");
        self.fallback.clone()
    }
}

/// Backend factory counting its invocations, so tests prove a rejected
/// request never constructs a backend.
pub(super) fn counting_factory(
    backend: FakeBackend,
) -> (
    Arc<AtomicUsize>,
    impl FnOnce(tokio::time::Instant) -> FakeBackend,
) {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ = calls.clone();
    let factory = move |_| {
        calls_.fetch_add(1, Ordering::SeqCst);
        backend
    };
    (calls, factory)
}

/// Paste state holding the fixture page-load token for `main`.
pub(super) fn gated_state() -> PasteImageState {
    let state = PasteImageState::default();
    state.store_token("main", NONCE.to_string(), 1);
    state
}

/// A request passing every gate for the loopback runtime.
pub(super) fn request_for(webview_url: &Url) -> GatedReadRequest<'_> {
    GatedReadRequest {
        label: "main",
        runtime_url: "http://localhost:5230/",
        webview_url,
        origin_header: Some("http://localhost:5230/"),
        paste_at_ms: 1_000,
        now_ms: 1_000,
        nonce: NONCE,
    }
}

/// Drive the production gated seam with a counting factory.
pub(super) async fn run_gated(
    backend: &FakeBackend,
    state: &PasteImageState,
    request: &GatedReadRequest<'_>,
) -> (Result<Option<PasteImagePayload>, Reject>, Arc<AtomicUsize>) {
    let (calls, factory) = counting_factory(backend.clone());
    let result = read_gated_clipboard(state, request, factory).await;
    (result, calls)
}

pub(super) fn png_payload() -> PasteImagePayload {
    PasteImagePayload {
        base64: "iVBORw0KGgoBAgM=".to_string(),
        mime: "image/png".to_string(),
        name: "image.png".to_string(),
    }
}

pub(super) fn jpeg_payload() -> PasteImagePayload {
    PasteImagePayload {
        base64: "/9j/4AECAw==".to_string(),
        mime: "image/jpeg".to_string(),
        name: "image.jpg".to_string(),
    }
}

pub(super) fn png_bytes() -> Vec<u8> {
    vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3]
}

pub(super) fn jpeg_bytes() -> Vec<u8> {
    vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]
}
