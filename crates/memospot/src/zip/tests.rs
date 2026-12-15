use super::*;
use async_zip::tokio::read::fs::ZipFileReader;

#[tokio::test]
async fn related_files_round_trip_streams_entries() {
    // GIVEN a main file plus related files larger than the copy buffer
    let dir = tempfile::tempdir().expect("tempdir");
    let main = dir.path().join("memos_prod.db");
    let wal = dir.path().join("memos_prod.db-wal");
    let shm = dir.path().join("memos_prod.db-shm");
    let main_bytes: Vec<u8> = (0..100_000_u32).map(|v| (v % 251) as u8).collect();
    let wal_bytes: Vec<u8> = (0..40_000_u32).map(|v| (v % 241) as u8).collect();
    tokio::fs::write(&main, &main_bytes)
        .await
        .expect("write main");
    tokio::fs::write(&wal, &wal_bytes).await.expect("write wal");
    tokio::fs::write(&shm, b"shm").await.expect("write shm");
    let output = dir.path().join("backup.zst.zip");

    // WHEN backing up the main file with related extensions
    related_files(&main, &["db-wal", "db-shm"], &output)
        .await
        .expect("backup");

    // THEN the archive holds byte-identical entries
    let reader = ZipFileReader::new(&output).await.expect("open zip");
    let names: Vec<String> = reader
        .file()
        .entries()
        .iter()
        .map(|entry| entry.filename().as_str().expect("name").to_string())
        .collect();
    assert_eq!(
        names,
        ["memos_prod.db", "memos_prod.db-wal", "memos_prod.db-shm"]
    );
    let expected = [&main_bytes, &wal_bytes, b"shm".as_slice()];
    for (index, want) in expected.into_iter().enumerate() {
        let mut entry = reader.reader_with_entry(index).await.expect("entry reader");
        let mut got = Vec::new();
        entry
            .read_to_end_checked(&mut got)
            .await
            .expect("read entry");
        assert_eq!(&got, want);
    }
}
