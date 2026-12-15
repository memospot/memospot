use super::*;

#[test]
fn reads_files_keeps_links_as_text_and_skips_the_rest() {
    // GIVEN a drop holding an image, a link, a directory, a missing path, and an oversize file
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("cat.png");
    std::fs::write(&image, b"pn").unwrap();
    let oversize = dir.path().join("huge.bin");
    std::fs::File::create(&oversize)
        .unwrap()
        .set_len(FILE_BYTES_MAX + 1)
        .unwrap();
    let paths = vec![
        image,
        PathBuf::from("https://example.com/a"),
        dir.path().to_path_buf(),
        dir.path().join("gone.png"),
        oversize,
    ];

    // WHEN the drop is read
    let payload = read(&paths);

    // THEN only the image is attached and the link is kept as text
    assert_eq!(
        payload,
        DroppedPayload {
            files: vec![DroppedFile {
                name: "cat.png".into(),
                mime: "image/png".into(),
                base64: "cG4=".into(),
            }],
            text: "https://example.com/a".into(),
        }
    );
}
