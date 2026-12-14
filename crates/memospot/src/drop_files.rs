//! File drop forwarding (Linux only).
//!
//! WebKitGTK gives file drops to the page with an empty `files` list and an
//! empty `text/uri-list`, so the Memos editor inserts the path as text and
//! drops elsewhere navigate the window to the file. Tauri's native handler
//! takes those drops instead; the dropped files are read here and replayed on
//! the page as a regular drop event carrying `File` objects.

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use log::warn;
use serde::Serialize;
use tauri::{Runtime, WebviewWindow};

/// Larger files are skipped: their bytes travel through a single `eval`.
const FILE_BYTES_MAX: u64 = 64 * 1024 * 1024;

pub(crate) static POLYFILL: &str = include_str!("polyfills/drop_files.js");

#[derive(Debug, PartialEq, Serialize)]
struct DroppedFile {
    name: String,
    mime: String,
    base64: String,
}

#[derive(Debug, PartialEq, Serialize)]
struct DroppedPayload {
    files: Vec<DroppedFile>,
    text: String,
}

/// Read the dropped paths off the main thread and replay them on `window`.
pub(crate) fn forward<R: Runtime>(window: WebviewWindow<R>, paths: Vec<PathBuf>) {
    tauri::async_runtime::spawn_blocking(move || {
        let payload = read(&paths);
        if payload.files.is_empty() && payload.text.is_empty() {
            return;
        }
        let Ok(json) = serde_json::to_string(&payload) else {
            return;
        };
        if window
            .eval(format!("window.__memospotDropFiles?.({json})"))
            .is_err()
        {
            warn!("file drop replay failed");
        }
    });
}

/// Regular files become attachments. Entries that are not absolute paths are
/// URIs from other apps (a dragged link) and are replayed as text. Directories,
/// missing paths, and files over [`FILE_BYTES_MAX`] are skipped.
fn read(paths: &[PathBuf]) -> DroppedPayload {
    let mut files = Vec::new();
    let mut text = Vec::new();
    for path in paths {
        if !path.is_absolute() {
            text.push(path.to_string_lossy().into_owned());
            continue;
        }
        match read_file(path) {
            Ok(Some(file)) => files.push(file),
            Ok(None) => {}
            Err(e) => warn!("skipping dropped file: {e}"),
        }
    }
    DroppedPayload {
        files,
        text: text.join("\n"),
    }
}

fn read_file(path: &Path) -> std::io::Result<Option<DroppedFile>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        warn!("skipping dropped entry that is not a file");
        return Ok(None);
    }
    if meta.len() > FILE_BYTES_MAX {
        warn!("skipping dropped file over {FILE_BYTES_MAX} bytes");
        return Ok(None);
    }
    let bytes = std::fs::read(path)?;
    Ok(Some(DroppedFile {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        mime: mime_guess::from_path(path)
            .first_or_octet_stream()
            .to_string(),
        base64: STANDARD.encode(&bytes),
    }))
}

#[cfg(test)]
mod tests {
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
}
