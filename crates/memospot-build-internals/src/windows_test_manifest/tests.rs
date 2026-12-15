use super::*;

const SAMPLE_RC: &str = r#"#pragma code_page(65001)
1 VERSIONINFO
FILEVERSION 1, 0, 4, 0
{
BLOCK "StringFileInfo"
{
BLOCK "040004b0"
{
VALUE "ProductName", "memospot"
}
}
}
2 ICON "C:\icons\icon.ico"
1 24
{
" <assembly manifestVersion=""1.0""> "
" <dependency name=""Common-Controls"" version=""6.0.0.0""/> "
" </assembly> "
}
"#;

#[test]
fn extracts_manifest_from_generated_resource_file() {
    // GIVEN a resource file in the shape `tauri-winres` writes
    // WHEN the manifest is extracted
    let manifest = extract_manifest_from_rc(SAMPLE_RC).expect("manifest should extract");

    // THEN the manifest XML is recovered with resource escaping undone.
    assert_eq!(
        manifest,
        "<assembly manifestVersion=\"1.0\">\n\
         <dependency name=\"Common-Controls\" version=\"6.0.0.0\"/>\n\
         </assembly>\n"
    );
}

#[test]
fn extraction_fails_without_manifest_block() {
    // GIVEN a resource file with no `1 24` manifest block
    let rc = "1 VERSIONINFO\nFILEVERSION 1, 0, 4, 0\n";

    // WHEN the manifest is extracted THEN no manifest is reported.
    assert_eq!(extract_manifest_from_rc(rc), None);
}

#[test]
fn detects_missing_comctl_v6_dependency() {
    // GIVEN manifests with and without the v6 dependency
    let complete = format!("<assembly>\n{COMCTL_V6_STANZA}</assembly>\n");
    let missing_stanza = "<assembly><assemblyIdentity name=\"Other\"/></assembly>";
    let stale_version = format!("<assembly name=\"{COMCTL_V6_NAME}\" version=\"5.82.0.0\"/>");

    // WHEN inspected THEN only the complete manifest passes.
    assert!(!manifest_needs_comctl_v6(&complete));
    // AND a missing stanza or a stale version both need the patch.
    assert!(manifest_needs_comctl_v6(missing_stanza));
    assert!(manifest_needs_comctl_v6(&stale_version));
}

#[test]
fn keeps_complete_manifest_untouched() {
    // GIVEN a manifest already declaring Common Controls v6
    let manifest = format!("<assembly>\n{COMCTL_V6_STANZA}</assembly>\n");

    // WHEN ensured THEN the manifest is returned unchanged.
    assert_eq!(ensure_comctl_v6(&manifest), manifest);
}

#[test]
fn inserts_stanza_before_assembly_close() {
    // GIVEN a manifest missing the v6 dependency
    let manifest = "<assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\">\n</assembly>\n";

    // WHEN ensured THEN the stanza lands inside the assembly root.
    let patched = ensure_comctl_v6(manifest);
    assert!(patched.contains(COMCTL_V6_NAME));
    assert!(patched.contains(COMCTL_V6_VERSION));
    assert!(patched.ends_with("</assembly>\n"));
    assert!(patched.starts_with("<assembly"));
}

#[test]
fn falls_back_to_minimal_manifest_without_assembly_root() {
    // GIVEN text with no `</assembly>` root to attach the stanza to
    // WHEN ensured THEN a standalone v6 manifest is returned.
    assert_eq!(ensure_comctl_v6("not xml"), MINIMAL_V6_MANIFEST);
}

#[test]
fn unescapes_resource_string_literals() {
    // GIVEN resource-escaped content
    // WHEN unescaped THEN quotes and backslashes are restored literally.
    assert_eq!(unescape_rc_string("a\"\"b\\\\c"), "a\"b\\c");
}
