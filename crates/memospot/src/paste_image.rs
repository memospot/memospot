//! Gated Linux clipboard-image read for image-only pastes.
//!
//! WebKitGTK reports an empty `DataTransfer` for image-only clipboards, so
//! the Memos editor never sees the pasted file. The injected polyfill calls
//! the `request_paste_image` command when it observes such an empty
//! transfer. This module owns the whole read behind that command: the gate
//! against the configured server origin, the per-webview page-load token
//! and single-flight state, backend construction for the shared deadline,
//! the clipboard read through a [`ClipboardRead`] adapter (GTK in
//! production, a recording fake in tests), MIME sniffing, base64 encoding,
//! and failure policy. Callers learn only the command signature, the origin
//! rule, the freshness window, and the payload shape.
//!
//! [`read_gated_clipboard`] is the one production seam: the command and the
//! tests drive it identically, so a rejected request provably never
//! constructs a backend or touches the clipboard. The gate runs first,
//! then the single-flight slot is claimed, then the monotonic deadline is
//! taken and the backend built for it; one budget covers the backend hops
//! and the encoding. Rejections return their reason unlogged for the
//! caller to report once; quiet `Ok(None)` outcomes are logged here.

#[cfg(target_os = "linux")]
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(target_os = "linux")]
use log::{info, warn};
#[cfg(target_os = "linux")]
use serde::Serialize;
#[cfg(target_os = "linux")]
use tauri::ipc::Request;
#[cfg(target_os = "linux")]
use tauri::{Manager, Runtime, State, Webview, command};
#[cfg(target_os = "linux")]
use url::{Host, Origin, Url};

#[cfg(target_os = "linux")]
use crate::runtime_config::AppState;

/// Lowest accepted age (`now_ms - paste_at_ms`), in milliseconds. A request
/// up to 200 ms early (page/backend clock skew) stays accepted.
#[cfg(target_os = "linux")]
pub(crate) const FRESHNESS_MIN_MS: i64 = -200;
/// Highest accepted age (`now_ms - paste_at_ms`), in milliseconds. A request
/// up to 2000 ms old stays accepted; older requests are stale.
#[cfg(target_os = "linux")]
pub(crate) const FRESHNESS_MAX_MS: i64 = 2000;
/// Single budget from gate acceptance to return, covering clipboard access,
/// encode, and IPC. A late reply is discarded.
#[cfg(target_os = "linux")]
pub(crate) const READ_BUDGET_MS: u64 = 2000;
/// Clipboard images holding more bytes are dropped before any copy lands.
#[cfg(target_os = "linux")]
pub(crate) const MAX_IMAGE_BYTES: u64 = 10_485_760;
/// Fallback pixbufs decoding to more pixel bytes are dropped before encoding.
#[cfg(target_os = "linux")]
pub(crate) const MAX_DECODED_PIXEL_BYTES: u64 = 67_108_864;
/// Clipboard targets tried in order; the first yielding bytes wins.
#[cfg(target_os = "linux")]
const PREFERRED_TARGETS: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
/// Length of a hex page-load nonce (`Uuid::new_v4().as_simple()`).
#[cfg(target_os = "linux")]
const NONCE_LEN: usize = 32;
/// Generic rejection surfaced to the page. Carries no bytes, URLs, origins,
/// or nonces.
#[cfg(target_os = "linux")]
pub(crate) const REJECT_MESSAGE: &str = "clipboard image request was rejected";

/// Synchronized Linux paste-image gate state.
///
/// Holds the per-webview page-load token `(nonce, epoch)`, the monotonically
/// increasing injection epoch, and the set of webview labels with a clipboard
/// read in flight. All mutation passes through the interior mutexes, so
/// holders never see a partially updated entry.
#[derive(Clone, Default)]
pub struct PasteImageState {
    tokens: Arc<Mutex<HashMap<String, (String, u64)>>>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    inflight: Arc<Mutex<HashSet<String>>>,
}

/// Guard releasing one webview's single-flight claim on drop.
///
/// The claim always releases on completion, timeout, or error, so one stuck
/// read can never disable paste until reload.
pub struct PasteInflightGuard {
    state: Arc<Mutex<HashSet<String>>>,
    label: String,
}

impl Drop for PasteInflightGuard {
    fn drop(&mut self) {
        if let Ok(mut inflight) = self.state.lock() {
            inflight.remove(&self.label);
        }
    }
}

// The token API is live only on Linux (the paste feature is Linux-only),
// but the state itself stays cross-platform so `AppState` is uniform;
// allow the resulting never-used methods off Linux rather than
// cfg-splitting the struct and every construction site.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl PasteImageState {
    /// Mint the next injection epoch, starting at 1.
    pub fn next_epoch(&self) -> u64 {
        self.epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1)
    }

    /// Record the page-load token for a webview, replacing any previous one.
    pub fn store_token(&self, label: &str, nonce: String, epoch: u64) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.insert(label.to_string(), (nonce, epoch));
        }
    }

    /// Read the current page-load token for a webview, if any.
    pub fn token_for(&self, label: &str) -> Option<(String, u64)> {
        self.tokens
            .lock()
            .ok()
            .and_then(|tokens| tokens.get(label).cloned())
    }

    /// Forget a webview's token, e.g. after its window is destroyed.
    pub fn remove(&self, label: &str) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.remove(label);
        }
    }

    /// Claim the single-flight slot for a webview, or [`None`] when a read
    /// for that webview is already running.
    pub fn try_acquire(&self, label: &str) -> Option<PasteInflightGuard> {
        let mut inflight = self.inflight.lock().ok()?;
        if !inflight.insert(label.to_string()) {
            return None;
        }
        Some(PasteInflightGuard {
            state: Arc::clone(&self.inflight),
            label: label.to_string(),
        })
    }
}

/// Image type detected by sniffing the clipboard bytes.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mime {
    Png,
    Jpeg,
    Webp,
}

#[cfg(target_os = "linux")]
impl Mime {
    fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::Png => "image.png",
            Self::Jpeg => "image.jpg",
            Self::Webp => "image.webp",
        }
    }
}

/// Detect the image type from leading magic bytes. The sniffed type wins
/// over the advertised clipboard target. Returns [`None`] for short or
/// unrecognized input.
#[cfg(target_os = "linux")]
pub(crate) fn sniff_mime(bytes: &[u8]) -> Option<Mime> {
    if bytes.len() >= 8 && bytes[..8] == [137, 80, 78, 71, 13, 10, 26, 10] {
        Some(Mime::Png)
    } else if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        Some(Mime::Jpeg)
    } else if bytes.len() >= 12 && bytes[..4] == *b"RIFF" && bytes[8..12] == *b"WEBP" {
        Some(Mime::Webp)
    } else {
        None
    }
}

/// Gate rejection with a log-only reason code. The page sees only
/// [`REJECT_MESSAGE`].
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reject {
    WebviewUrl,
    WebviewOriginMismatch,
    RequestOriginMismatch,
    UnparseableOrigin,
    MissingOrigin,
    OpaqueOrigin,
    IneligibleOrigin,
    Stale,
    Future,
    NonceMismatch,
    MalformedNonce,
    MissingToken,
    Overlap,
}

#[cfg(target_os = "linux")]
impl Reject {
    fn reason(self) -> &'static str {
        match self {
            Self::WebviewUrl => "webview-url",
            Self::WebviewOriginMismatch => "webview-origin-mismatch",
            Self::RequestOriginMismatch => "request-origin-mismatch",
            Self::UnparseableOrigin => "unparseable-origin",
            Self::MissingOrigin => "missing-origin",
            Self::OpaqueOrigin => "opaque-origin",
            Self::IneligibleOrigin => "ineligible-origin",
            Self::Stale => "stale",
            Self::Future => "future",
            Self::NonceMismatch => "nonce-mismatch",
            Self::MalformedNonce => "malformed-nonce",
            Self::MissingToken => "missing-token",
            Self::Overlap => "overlap",
        }
    }
}

/// Distinct wrapper types keep runtime, webview, and page-supplied values apart.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct RuntimeUrl(pub Url);
/// Distinct wrapper types keep runtime, webview, and page-supplied values apart.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct WebviewUrl(pub Url);
/// Distinct wrapper types keep runtime, webview, and page-supplied values apart.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct ExpectedNonce(pub String);
/// Distinct wrapper types keep runtime, webview, and page-supplied values apart.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct PageNonce(pub String);

/// Gate inputs bundled as one request. Freshness and the nonce are staleness
/// guards only; the origin match is the trust anchor.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct GateInput {
    pub runtime_url: RuntimeUrl,
    pub webview_url: WebviewUrl,
    pub request_origin: Origin,
    pub paste_at_ms: i64,
    pub now_ms: i64,
    pub expected_nonce: ExpectedNonce,
    pub provided_nonce: PageNonce,
}

/// Whether a byte length fits the image cap before it is materialized.
#[cfg(target_os = "linux")]
pub(crate) fn within_image_cap(len: u64) -> bool {
    len <= MAX_IMAGE_BYTES
}

/// Whether decoded pixbuf dimensions fit the pixel cap before encoding.
/// Saturates so hostile dimensions fail closed instead of overflowing.
#[cfg(target_os = "linux")]
pub(crate) fn within_pixel_cap(width: i32, height: i32, channels: i32) -> bool {
    let pixels = (width as u64)
        .saturating_mul(height as u64)
        .saturating_mul(channels as u64);
    pixels <= MAX_DECODED_PIXEL_BYTES
}

/// Classify materialized target bytes: empty counts as missing so the read
/// falls through to the next target; over-cap bytes drop the whole read.
#[cfg(target_os = "linux")]
pub(crate) fn classify_contents(bytes: &[u8]) -> ContentsRead {
    if bytes.is_empty() {
        ContentsRead::Missing
    } else if !within_image_cap(bytes.len() as u64) {
        ContentsRead::Oversize
    } else {
        ContentsRead::Bytes(bytes.to_vec())
    }
}

/// Whether a page-load nonce has the expected hex shape.
#[cfg(target_os = "linux")]
pub(crate) fn is_hex_nonce(nonce: &str) -> bool {
    nonce.len() == NONCE_LEN && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether an origin may invoke the read: any `https:` origin, or `http:`
/// on exactly `localhost`, `127.0.0.1`, or `::1`.
#[cfg(target_os = "linux")]
pub(crate) fn eligible_origin(origin: &Origin) -> bool {
    let Origin::Tuple(scheme, host, _) = origin else {
        return false;
    };
    if scheme == "https" {
        return true;
    }
    if scheme != "http" {
        return false;
    }
    match host {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => *address == std::net::Ipv4Addr::LOCALHOST,
        Host::Ipv6(address) => *address == std::net::Ipv6Addr::LOCALHOST,
    }
}

/// Parse the request `Origin` header and require it to match the webview.
/// A missing, opaque, or unparseable header fails closed, as does any
/// mismatch with the webview origin.
#[cfg(target_os = "linux")]
pub(crate) fn parse_request_origin(
    header: Option<&str>,
    webview_url: &Url,
) -> Result<Origin, Reject> {
    let raw = header.ok_or(Reject::MissingOrigin)?;
    if raw == "null" {
        return Err(Reject::OpaqueOrigin);
    }
    let parsed = Url::parse(raw).map_err(|_| Reject::UnparseableOrigin)?;
    let origin = parsed.origin();
    if matches!(origin, Origin::Opaque(_)) {
        return Err(Reject::OpaqueOrigin);
    }
    if origin != webview_url.origin() {
        return Err(Reject::RequestOriginMismatch);
    }
    Ok(origin)
}

/// Check one clipboard-read request. Every gate runs before any clipboard
/// access; the first failure rejects the whole request.
#[cfg(target_os = "linux")]
pub(crate) fn check_request_allowed(input: &GateInput) -> Result<(), Reject> {
    let runtime_origin = input.runtime_url.0.origin();
    let webview_origin = input.webview_url.0.origin();
    if matches!(runtime_origin, Origin::Opaque(_))
        || matches!(webview_origin, Origin::Opaque(_))
    {
        return Err(Reject::UnparseableOrigin);
    }
    if webview_origin != runtime_origin {
        return Err(Reject::WebviewOriginMismatch);
    }
    if input.request_origin != runtime_origin {
        return Err(Reject::RequestOriginMismatch);
    }
    if !eligible_origin(&runtime_origin) {
        return Err(Reject::IneligibleOrigin);
    }
    let age = input.now_ms.saturating_sub(input.paste_at_ms);
    if age > FRESHNESS_MAX_MS {
        return Err(Reject::Stale);
    }
    if age < FRESHNESS_MIN_MS {
        return Err(Reject::Future);
    }
    if !is_hex_nonce(&input.provided_nonce.0) {
        return Err(Reject::MalformedNonce);
    }
    if input.provided_nonce.0 != input.expected_nonce.0 {
        return Err(Reject::NonceMismatch);
    }
    Ok(())
}

/// Validate the request parts the command gathered. Returns the bundled
/// gate input on success.
#[cfg(target_os = "linux")]
pub(crate) fn gate_request(
    runtime_url: &str,
    webview_url: &Url,
    origin_header: Option<&str>,
    paste_at_ms: i64,
    now_ms: i64,
    expected_nonce: Option<String>,
    provided_nonce: &str,
) -> Result<GateInput, Reject> {
    let runtime = Url::parse(runtime_url).map_err(|_| Reject::UnparseableOrigin)?;
    if matches!(runtime.origin(), Origin::Opaque(_)) {
        return Err(Reject::UnparseableOrigin);
    }
    let request_origin = parse_request_origin(origin_header, webview_url)?;
    let expected = ExpectedNonce(expected_nonce.ok_or(Reject::MissingToken)?);
    let input = GateInput {
        runtime_url: RuntimeUrl(runtime),
        webview_url: WebviewUrl(webview_url.clone()),
        request_origin,
        paste_at_ms,
        now_ms,
        expected_nonce: expected,
        provided_nonce: PageNonce(provided_nonce.to_string()),
    };
    check_request_allowed(&input)?;
    Ok(input)
}

/// One clipboard target read.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ContentsRead {
    /// No bytes for this target; try the next one.
    Missing,
    /// Over the image cap; the whole read drops.
    Oversize,
    Bytes(Vec<u8>),
}

/// Fallback pixbuf read.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FallbackRead {
    /// No image available; the read yields nothing.
    Missing,
    /// Over a cap; the whole read drops.
    Oversize,
    /// PNG-encoded fallback bytes.
    Bytes(Vec<u8>),
}

/// System seam for clipboard reads. The fake adapter records access so tests
/// prove no read happens before every gate passes.
#[cfg(target_os = "linux")]
pub(crate) trait ClipboardRead {
    fn read_contents(&self, target: &'static str) -> impl Future<Output = ContentsRead> + Send;
    fn read_fallback_png(&self) -> impl Future<Output = FallbackRead> + Send;
}

/// Outcome of one gated clipboard read.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadResult {
    Image {
        bytes: Vec<u8>,
        mime: Mime,
    },
    /// Empty clipboard or no image available; a quiet no-op.
    NoImage,
    /// A target or the fallback exceeded a size cap.
    Oversize,
    /// Returned bytes matched no known image type.
    Unsniffable,
}

/// One gated clipboard-read request: the parts the command gathered from
/// Tauri, plus the webview label binding the page-load token and the
/// single-flight slot. The borrows must outlive the read.
#[cfg(target_os = "linux")]
pub(crate) struct GatedReadRequest<'a> {
    pub(crate) label: &'a str,
    pub(crate) runtime_url: &'a str,
    pub(crate) webview_url: &'a Url,
    pub(crate) origin_header: Option<&'a str>,
    pub(crate) paste_at_ms: i64,
    pub(crate) now_ms: i64,
    pub(crate) nonce: &'a str,
}

/// Run one gated clipboard read through a backend built for the read budget.
///
/// Ordering is the safety property: the gate runs first against the token
/// stored for `request.label`, then the single-flight slot is claimed,
/// then the monotonic deadline is taken and `backend_for` builds the
/// backend for it. A rejected request therefore never constructs a
/// backend and never touches the clipboard. The single budget, taken from
/// gate acceptance, covers the backend hops and the encoding; a late
/// completion is a quiet `Ok(None)`. The claim is held across the read
/// and the encoding and releases on every return path. Rejections return
/// their [`Reject`] reason unlogged for the caller to report once;
/// `Ok(None)` outcomes (no image, oversize, unsniffable bytes, encoding
/// failure, timeout) are logged here exactly once.
#[cfg(target_os = "linux")]
pub(crate) async fn read_gated_clipboard<B, F>(
    state: &PasteImageState,
    request: &GatedReadRequest<'_>,
    backend_for: F,
) -> Result<Option<PasteImagePayload>, Reject>
where
    B: ClipboardRead,
    F: FnOnce(tokio::time::Instant) -> B,
{
    gate_request(
        request.runtime_url,
        request.webview_url,
        request.origin_header,
        request.paste_at_ms,
        request.now_ms,
        state.token_for(request.label).map(|(nonce, _)| nonce),
        request.nonce,
    )?;
    let _guard = state.try_acquire(request.label).ok_or(Reject::Overlap)?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(READ_BUDGET_MS);
    let backend = backend_for(deadline);
    let work = async {
        match read_clipboard(&backend).await {
            ReadResult::Image { bytes, mime } => {
                match tokio::task::spawn_blocking(move || STANDARD.encode(&bytes)).await {
                    Ok(encoded) => {
                        info!("paste image served");
                        Some(PasteImagePayload {
                            base64: encoded,
                            mime: mime.mime_type().to_string(),
                            name: mime.file_name().to_string(),
                        })
                    }
                    Err(error) => {
                        warn!("paste image read failed to encode the image: {error}");
                        None
                    }
                }
            }
            ReadResult::NoImage => {
                warn!("paste image read found no image");
                None
            }
            ReadResult::Oversize => {
                warn!("paste image read dropped an oversize image");
                None
            }
            ReadResult::Unsniffable => {
                warn!("paste image read dropped undetectable bytes");
                None
            }
        }
    };
    match tokio::time::timeout_at(deadline, work).await {
        Err(_) => {
            warn!("paste image read timed out");
            Ok(None)
        }
        Ok(payload) => Ok(payload),
    }
}

/// Read the clipboard through a backend: preferred MIME targets in order,
/// then the pixbuf fallback. Empty targets fall through; oversize or
/// unsniffable bytes drop the whole read.
#[cfg(target_os = "linux")]
async fn read_clipboard<B: ClipboardRead>(backend: &B) -> ReadResult {
    for target in PREFERRED_TARGETS {
        match backend.read_contents(target).await {
            ContentsRead::Missing => continue,
            ContentsRead::Oversize => return ReadResult::Oversize,
            ContentsRead::Bytes(bytes) => {
                return match sniff_mime(&bytes) {
                    Some(mime) => ReadResult::Image { bytes, mime },
                    None => ReadResult::Unsniffable,
                };
            }
        }
    }
    match backend.read_fallback_png().await {
        FallbackRead::Missing => ReadResult::NoImage,
        FallbackRead::Oversize => ReadResult::Oversize,
        FallbackRead::Bytes(png) => match sniff_mime(&png) {
            Some(mime) => ReadResult::Image { bytes: png, mime },
            None => ReadResult::Unsniffable,
        },
    }
}

/// Image payload returned to the polyfill for replay.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct PasteImagePayload {
    pub base64: String,
    pub mime: String,
    pub name: String,
}

#[cfg(target_os = "linux")]
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|span| span.as_millis().try_into().unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn fail(reason: Reject) -> String {
    warn!("paste image request rejected: {}", reason.reason());
    REJECT_MESSAGE.to_string()
}

/// Request the clipboard image for an image-only paste.
///
/// The polyfill calls this only after its empty-transfer gate passes. Every
/// gate runs before any clipboard access; failures answer with a generic
/// rejection and one reason-coded `warn!`, never with bytes, URLs, origins,
/// or nonces.
#[cfg(target_os = "linux")]
#[command]
pub(crate) async fn request_paste_image<R: Runtime>(
    webview: Webview<R>,
    request: Request<'_>,
    state: State<'_, AppState>,
    paste_at_ms: i64,
    nonce: String,
) -> Result<Option<PasteImagePayload>, String> {
    let label = webview.label().to_string();
    let webview_url = webview.url().map_err(|_| fail(Reject::WebviewUrl))?;
    let origin_header = match request.headers().get("origin") {
        None => None,
        Some(value) => Some(
            value
                .to_str()
                .map_err(|_| fail(Reject::UnparseableOrigin))?,
        ),
    };
    let runtime_url = state.runtime.active_server.target.url().unwrap_or_default();
    let app = webview.app_handle().clone();
    read_gated_clipboard(
        &state.paste,
        &GatedReadRequest {
            label: &label,
            runtime_url,
            webview_url: &webview_url,
            origin_header,
            paste_at_ms,
            now_ms: now_ms(),
            nonce: &nonce,
        },
        move |deadline| super::paste_image_gtk::GtkRead { app, deadline },
    )
    .await
    .map_err(fail)
}

/// Render the polyfill with its page-load nonce and epoch. The nonce is
/// hex-only, so interpolation cannot break out of the string literal.
#[cfg(target_os = "linux")]
pub(crate) fn polyfill_js(nonce: &str, epoch: u64) -> String {
    // The only caller mints `Uuid::new_v4().as_simple()`; a non-hex nonce
    // here is a programming error, so fail loudly in every build.
    assert!(is_hex_nonce(nonce));
    include_str!("polyfills/paste_image.js")
        .replacen("__MEMOSPOT_PASTE_NONCE__", nonce, 1)
        .replacen("__MEMOSPOT_PASTE_EPOCH__", &epoch.to_string(), 1)
}

/// Mint a page-load token and inject the Linux paste polyfill. The token is
/// stored before injection so a racing paste still validates.
#[cfg(target_os = "linux")]
pub(crate) fn inject_polyfill<R: Runtime>(webview: &Webview<R>) {
    let label = webview.label().to_string();
    let paste = webview.state::<AppState>().paste.clone();
    let epoch = paste.next_epoch();
    let nonce = uuid::Uuid::new_v4().as_simple().to_string();
    debug_assert!(is_hex_nonce(&nonce));
    paste.store_token(&label, nonce.clone(), epoch);
    if webview.eval(polyfill_js(&nonce, epoch)).is_err() {
        warn!("paste image polyfill injection failed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_tokens_are_scoped_per_webview_label() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();
        let first = "a".repeat(32);
        let second = "b".repeat(32);

        // WHEN tokens are stored for two labels
        state.store_token("main", first.clone(), 1);
        state.store_token("settings", second.clone(), 2);

        // THEN each label reads its own token
        assert_eq!(state.token_for("main"), Some((first, 1)));
        assert_eq!(state.token_for("settings"), Some((second.clone(), 2)));

        // AND overwriting one label leaves the other alone
        let third = "c".repeat(32);
        state.store_token("main", third.clone(), 3);
        assert_eq!(state.token_for("main"), Some((third, 3)));
        assert_eq!(state.token_for("settings"), Some((second, 2)));

        // AND removing one label forgets only that token
        state.remove("main");
        assert_eq!(state.token_for("main"), None);
        assert!(state.token_for("settings").is_some());
    }

    #[test]
    fn paste_single_flight_releases_on_drop() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();

        // WHEN a claim is held for one label
        let guard = state.try_acquire("main").expect("first claim should hold");

        // THEN a second claim for the same label fails while another label succeeds
        assert!(state.try_acquire("main").is_none());
        let _other = state
            .try_acquire("settings")
            .expect("other labels are independent");

        // AND dropping the guard frees the slot
        drop(guard);
        assert!(state.try_acquire("main").is_some());
    }

    #[test]
    fn paste_epoch_increases_monotonically() {
        // GIVEN a fresh paste state
        let state = PasteImageState::default();

        // WHEN epochs are minted THEN each exceeds the last, starting at 1
        let first = state.next_epoch();
        let second = state.next_epoch();
        assert_eq!(first, 1);
        assert!(second > first);
    }

    #[cfg(target_os = "linux")]
    mod gated {
        use super::super::*;

        use std::collections::HashMap;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        use serde_json::json;
        use tauri::ipc::{CallbackFn, InvokeBody};
        use tauri::test::{
            INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
        };
        use tauri::webview::InvokeRequest;
        use tauri::{App, WebviewWindow, WebviewWindowBuilder};
        use tempfile::TempDir;

        /// Fixed test fixture, not a secret: the page-load nonce is
        /// defense-in-depth only (origin is the trust anchor) and is minted per
        /// load in production via `Uuid::new_v4`; tests pin one value for
        /// deterministic assertions.
        const NONCE: &str = "0123456789abcdef0123456789abcdef";

        fn runtime_url() -> Url {
            "http://localhost:5230/".parse().expect("runtime URL")
        }

        fn passing_input() -> GateInput {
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

        fn gated(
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

        #[test]
        fn sniff_mime_detects_png_jpeg_and_webp() {
            // GIVEN leading magic bytes for each supported type
            let png = [137, 80, 78, 71, 13, 10, 26, 10, 0];
            let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0];
            let webp = *b"RIFF\x00\x00\x00\x00WEBP";

            // WHEN sniffed THEN each maps to its MIME
            assert_eq!(sniff_mime(&png), Some(Mime::Png));
            assert_eq!(sniff_mime(&jpeg), Some(Mime::Jpeg));
            assert_eq!(sniff_mime(&webp), Some(Mime::Webp));

            // AND short or unknown input detects nothing
            assert_eq!(sniff_mime(&[]), None);
            assert_eq!(sniff_mime(&[0xFF, 0xD8]), None);
            assert_eq!(sniff_mime(b"GIF89a"), None);
        }

        #[test]
        fn size_cap_predicates_reject_overflowing_dimensions() {
            // GIVEN the 10 MiB image cap and the 67 M decoded-pixel cap
            // WHEN lengths and dimensions are classified
            // THEN exact caps pass and anything above fails
            assert!(within_image_cap(MAX_IMAGE_BYTES));
            assert!(!within_image_cap(MAX_IMAGE_BYTES + 1));
            assert!(within_pixel_cap(4096, 4096, 4));
            assert!(!within_pixel_cap(8192, 8192, 4));

            // AND hostile dimensions fail closed instead of overflowing
            assert!(!within_pixel_cap(i32::MAX, i32::MAX, 4));
        }

        #[test]
        fn polyfill_js_carries_exactly_one_hex_nonce_and_epoch() {
            // GIVEN a hex nonce and an epoch
            let epoch = 7;

            // WHEN the polyfill is rendered THEN both placeholders are gone
            let rendered = polyfill_js(NONCE, epoch);
            assert!(!rendered.contains("__MEMOSPOT_PASTE_NONCE__"));
            assert!(!rendered.contains("__MEMOSPOT_PASTE_EPOCH__"));

            // AND the nonce appears verbatim exactly once, so no breakout is possible
            assert_eq!(rendered.matches(NONCE).count(), 1);
            assert!(rendered.contains(&format!("{epoch}")));

            // AND non-hex input is never a valid nonce
            assert!(!is_hex_nonce("ab\"; alert(1)//"));
            assert!(!is_hex_nonce(&"a".repeat(31)));
        }

        /// Fake clipboard recording every access for ordering assertions.
        /// Clones share the access log, so a backend moved into the gated
        /// factory stays observable after the read.
        #[derive(Clone)]
        struct FakeBackend {
            accesses: Arc<Mutex<Vec<&'static str>>>,
            contents: HashMap<&'static str, ContentsRead>,
            fallback: FallbackRead,
            hangs: bool,
        }

        impl FakeBackend {
            fn with(contents: &[(&'static str, ContentsRead)], fallback: FallbackRead) -> Self {
                Self {
                    accesses: Arc::new(Mutex::new(Vec::new())),
                    contents: contents.iter().cloned().collect(),
                    fallback,
                    hangs: false,
                }
            }

            fn accesses(&self) -> Vec<&'static str> {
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
        fn counting_factory(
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
        fn gated_state() -> PasteImageState {
            let state = PasteImageState::default();
            state.store_token("main", NONCE.to_string(), 1);
            state
        }

        /// A request passing every gate for the loopback runtime.
        fn request_for(webview_url: &Url) -> GatedReadRequest<'_> {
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
        async fn run_gated(
            backend: &FakeBackend,
            state: &PasteImageState,
            request: &GatedReadRequest<'_>,
        ) -> (Result<Option<PasteImagePayload>, Reject>, Arc<AtomicUsize>) {
            let (calls, factory) = counting_factory(backend.clone());
            let result = read_gated_clipboard(state, request, factory).await;
            (result, calls)
        }

        fn png_payload() -> PasteImagePayload {
            PasteImagePayload {
                base64: "iVBORw0KGgoBAgM=".to_string(),
                mime: "image/png".to_string(),
                name: "image.png".to_string(),
            }
        }

        fn jpeg_payload() -> PasteImagePayload {
            PasteImagePayload {
                base64: "/9j/4AECAw==".to_string(),
                mime: "image/jpeg".to_string(),
                name: "image.jpg".to_string(),
            }
        }

        fn png_bytes() -> Vec<u8> {
            vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3]
        }

        fn jpeg_bytes() -> Vec<u8> {
            vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]
        }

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

        fn mock_state(store: &crate::runtime_config::ConfigStore) -> AppState {
            use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
            use config::Config;
            use std::path::PathBuf;
            use std::sync::{Arc, RwLock};

            let maximized = store
                .snapshot()
                .current
                .memospot
                .window
                .maximized
                .unwrap_or_default();
            let runtime = RuntimeContext {
                paths: RuntimePaths {
                    memos_bin: PathBuf::new(),
                    memos_data: PathBuf::new(),
                    memos_db_file: PathBuf::new(),
                    memospot_config_file: PathBuf::new(),
                    memospot_cwd: PathBuf::new(),
                    memospot_data: PathBuf::new(),
                },
                active_server: ActiveServer {
                    target: crate::remote::ServerTarget::Managed {
                        url: "http://localhost:5230/".into(),
                    },
                    user_agent: "test".into(),
                },
                memos: Config::default().memos,
            };
            AppState {
                runtime: runtime.clone(),
                managed_memos_server: crate::managed_server::ManagedMemosServer::system(
                    PathBuf::new(),
                )
                .bind(runtime),
                config: store.clone(),
                memos_version: Arc::new(RwLock::new(None)),
                spawn_failure: Arc::new(RwLock::new(None)),
                zoom_level: Arc::new(RwLock::new(1.0)),
                window_states: crate::window_state::WindowStateQueue::new(
                    store.clone(),
                    maximized,
                ),
                paste: crate::paste_image::PasteImageState::default(),
            }
        }

        #[tokio::test]
        async fn rejected_request_answers_generic_error_without_clipboard_access() {
            // GIVEN a mock app with the paste command and a stored page-load token
            let dir = TempDir::new().expect("tempdir");
            let config = config::Config::default();
            let store = crate::runtime_config::ConfigStore::new(
                config,
                config::Config::default(),
                dir.path().join("memospot.yaml"),
            );
            let state = mock_state(&store);
            state.paste.store_token("main", NONCE.to_string(), 1);
            let app = mock_builder()
                .invoke_handler(tauri::generate_handler![super::request_paste_image])
                .manage(state)
                .build(mock_context(noop_assets()))
                .expect("mock app should build");
            let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview should build");
            let _app: App<MockRuntime> = app;

            // WHEN a request arrives without an Origin header
            let local = if cfg!(any(windows, target_os = "android")) {
                "https://tauri.localhost"
            } else {
                "tauri://localhost"
            };
            let error = get_ipc_response(
                &webview,
                InvokeRequest {
                    cmd: "request_paste_image".into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: local.parse().expect("local URL"),
                    body: InvokeBody::Json(json!({ "pasteAtMs": 1_000, "nonce": NONCE })),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .expect_err("request without origin should be rejected");

            // THEN the page sees only the generic rejection
            assert_eq!(error, json!(REJECT_MESSAGE));
            let _window: WebviewWindow<MockRuntime> = webview;
        }
    }
}
