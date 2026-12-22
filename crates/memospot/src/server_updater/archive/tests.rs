use super::*;
use async_zip::base::write::ZipFileWriter;
use async_zip::tokio::write::ZipFileWriter as TokioZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use std::sync::Arc;
use tempfile::TempDir;
use tokio_util::compat::FuturesAsyncWriteCompatExt;

fn cancelled() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// Write a deflate zip fixture. `mode` overrides the unix mode
/// bits when present (used for symlink entries).
async fn write_zip(
    path: &Path,
    entries: &[(&str, &[u8], Option<u16>)],
) -> Result<(), Box<dyn std::error::Error>> {
    let file = tokio::fs::File::create(path).await?;
    let mut writer: TokioZipFileWriter<tokio::fs::File> = ZipFileWriter::with_tokio(file);
    for (name, bytes, mode) in entries {
        let mut builder =
            ZipEntryBuilder::new((*name).to_string().into(), Compression::Deflate);
        if let Some(mode) = mode {
            builder = builder.unix_permissions(*mode);
        }
        let entry_writer = writer.write_entry_stream(builder).await?;
        let mut compat = entry_writer.compat_write();
        tokio::io::AsyncWriteExt::write_all(&mut compat, bytes).await?;
        compat.into_inner().close().await?;
    }
    writer.close().await?;
    Ok(())
}

#[tokio::test]
async fn zip_with_binary_and_sibling_dist_extracts() {
    // GIVEN a zip carrying the binary nested beside a dist tree
    let dir = TempDir::new().expect("tempdir");
    let archive = dir.path().join("asset.zip");
    write_zip(
        &archive,
        &[
            ("bundle/memos", b"binary-bytes", None),
            ("bundle/dist/index.html", b"<html/>", None),
            ("bundle/notes.txt", b"ignored", None),
        ],
    )
    .await
    .expect("zip fixture");

    // WHEN extracted THEN exactly the candidate and its sibling
    // dist stage under the extraction root
    let extracted = extract(&archive, &dir.path().join("staging"), 1024, &cancelled())
        .await
        .expect("extract");
    assert!(extracted.binary_path.ends_with("bundle/memos"));
    assert_eq!(
        std::fs::read(&extracted.binary_path).expect("binary bytes"),
        b"binary-bytes"
    );
    let dist = extracted.dist_dir.expect("dist stages");
    assert!(dist.ends_with("bundle/dist"));
    assert_eq!(
        std::fs::read(dist.join("index.html")).expect("dist file"),
        b"<html/>"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&extracted.binary_path)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "binary is executable");
    }
}

#[tokio::test]
async fn zip_rejects_traversal_link_and_oversized_entries() {
    // GIVEN unsafe zip fixtures, one hazard per archive
    let dir = TempDir::new().expect("tempdir");

    let traversal = dir.path().join("traversal.zip");
    write_zip(
        &traversal,
        &[("../memos", b"x", None), ("memos", b"y", None)],
    )
    .await
    .expect("traversal fixture");
    assert!(matches!(
        extract(&traversal, &dir.path().join("s1"), 1024, &cancelled()).await,
        Err(ArchiveError::UnsafeEntry(_))
    ));

    let link = dir.path().join("link.zip");
    write_zip(
        &link,
        &[("memos", b"x", None), ("link", b"memos", Some(0o120777))],
    )
    .await
    .expect("link fixture");
    assert!(matches!(
        extract(&link, &dir.path().join("s2"), 1024, &cancelled()).await,
        Err(ArchiveError::UnsafeEntry(_))
    ));

    // AND an entry larger than the cap derived from a zero-size asset
    let oversized = dir.path().join("oversized.zip");
    let big = vec![0u8; 64 * 1024 * 1024 + 1];
    write_zip(&oversized, &[("memos", &big, None)])
        .await
        .expect("oversized fixture");
    assert!(matches!(
        extract(&oversized, &dir.path().join("s3"), 0, &cancelled()).await,
        Err(ArchiveError::TooLarge { .. })
    ));
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let mut crc = index as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *entry = crc;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

#[tokio::test]
async fn zip_streamed_bytes_past_declared_sizes_still_hit_the_cap() {
    // GIVEN a hand-built zip declaring an uncompressed size of
    // 10 bytes while its deflate stream expands past the cap
    let dir = TempDir::new().expect("tempdir");
    let big = vec![0u8; 64 * 1024 * 1024 + 1024];
    let compressed = {
        use std::io::Write;
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&big).expect("deflate fixture");
        encoder.finish().expect("finish deflate")
    };
    let name = b"memos";
    let crc = crc32(&big);
    let declared = 10u32;
    let mut bytes: Vec<u8> = Vec::new();
    // Local file header (method 8 = deflate, declared size lies).
    bytes.extend_from_slice(b"PK\x03\x04");
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&crc.to_le_bytes());
    bytes.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&declared.to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(&compressed);
    // Central directory header for the single entry.
    let cd_offset = bytes.len() as u32;
    bytes.extend_from_slice(b"PK\x01\x02");
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&20u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&crc.to_le_bytes());
    bytes.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&declared.to_le_bytes());
    bytes.extend_from_slice(&(name.len() as u16).to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(name);
    let cd_size = bytes.len() as u32 - cd_offset;
    // End of central directory.
    bytes.extend_from_slice(b"PK\x05\x06");
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&cd_size.to_le_bytes());
    bytes.extend_from_slice(&cd_offset.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    let lying = dir.path().join("lying.zip");
    tokio::fs::write(&lying, &bytes)
        .await
        .expect("lying fixture");

    // WHEN extracted with a zero-size asset (cap = 64 MiB)
    // THEN the streamed-bytes cap rejects it anyway even though
    // the declared sizes pass the metadata pass
    let result = extract(&lying, &dir.path().join("s"), 0, &cancelled()).await;
    assert!(
        matches!(result, Err(ArchiveError::TooLarge { .. })),
        "actual: {result:?}"
    );
}

#[tokio::test]
async fn zip_requires_exactly_one_binary_candidate() {
    // GIVEN archives with zero and with two binary candidates
    let dir = TempDir::new().expect("tempdir");

    let none = dir.path().join("none.zip");
    write_zip(&none, &[("dist/index.html", b"x", None)])
        .await
        .expect("zero fixture");
    assert!(matches!(
        extract(&none, &dir.path().join("s1"), 1024, &cancelled()).await,
        Err(ArchiveError::NoBinaryCandidate)
    ));

    let two = dir.path().join("two.zip");
    write_zip(
        &two,
        &[("a/memos", b"x", None), ("b/memos.exe", b"y", None)],
    )
    .await
    .expect("two fixture");
    match extract(&two, &dir.path().join("s2"), 1024, &cancelled()).await {
        Err(ArchiveError::MultipleBinaryCandidates(names)) => assert_eq!(names.len(), 2),
        other => panic!("expected multiple candidates, got {other:?}"),
    }
}

fn write_tar_gz(path: &Path, entries: &[(&str, &[u8])]) -> std::io::Result<()> {
    let file = std::fs::File::create(path)?;
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
    let mut builder = tar::Builder::new(gz);
    for (name, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, *bytes)?;
    }
    builder.finish()?;
    Ok(())
}

#[tokio::test]
async fn tar_gz_with_binary_and_dist_extracts() {
    // GIVEN a tar.gz in the upstream flat layout
    let dir = TempDir::new().expect("tempdir");
    let archive = dir.path().join("asset.tar.gz");
    write_tar_gz(&archive, &[("memos", b"binary"), ("dist/app.js", b"js")])
        .expect("tar fixture");

    // WHEN extracted THEN binary and sibling dist stage at root
    let extracted = extract(&archive, &dir.path().join("staging"), 1024, &cancelled())
        .await
        .expect("extract");
    assert_eq!(
        extracted
            .binary_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .as_deref(),
        Some("memos")
    );
    let dist = extracted.dist_dir.expect("dist stages");
    assert_eq!(
        std::fs::read(dist.join("app.js")).expect("dist file"),
        b"js"
    );
}

#[tokio::test]
async fn raw_asset_copies_as_the_binary_candidate() {
    // GIVEN a raw binary asset (no archive framing) already
    // inside the staging directory it extracts into — the
    // production layout, where copy-onto-itself would truncate
    let dir = TempDir::new().expect("tempdir");
    let staging = dir.path().join("staging");
    std::fs::create_dir_all(&staging).expect("staging dir");
    let asset = staging.join("memos_26.11.3_linux_amd64");
    std::fs::write(&asset, b"raw-bytes").expect("raw fixture");

    // WHEN extracted THEN it stages under the platform binary name
    let extracted = extract(&asset, &staging, 9, &cancelled())
        .await
        .expect("extract");
    assert_eq!(
        extracted
            .binary_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .as_deref(),
        Some(super::super::journal::binary_file_name())
    );
    assert_eq!(
        std::fs::read(&extracted.binary_path).expect("raw bytes"),
        b"raw-bytes"
    );
    assert_eq!(extracted.dist_dir, None);
}

#[tokio::test]
async fn preset_cancel_aborts_before_extraction() {
    // GIVEN a cancelled token before extraction starts
    let dir = TempDir::new().expect("tempdir");
    let asset = dir.path().join("memos");
    std::fs::write(&asset, b"raw").expect("raw fixture");
    let flag = Arc::new(AtomicBool::new(true));

    // WHEN extracted THEN it refuses immediately
    assert!(matches!(
        extract(&asset, &dir.path().join("staging"), 3, &flag).await,
        Err(ArchiveError::Cancelled)
    ));
}
