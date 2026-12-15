use super::super::*;
use super::support::*;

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
