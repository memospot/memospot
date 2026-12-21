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

#[cfg(test)]
mod tests;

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
    let runtime_snapshot = state.runtime_snapshot();
    let runtime_url = runtime_snapshot
        .active_server
        .target
        .url()
        .unwrap_or_default();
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
