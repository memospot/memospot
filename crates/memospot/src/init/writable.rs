//! Writability probe for startup paths.
//!
//! The probe returns the last error it saw so startup callers can report
//! why a path is not writable instead of a bare yes/no.

use std::io;
use std::path::Path;

/// Probe whether `path` can be written to, returning the failure reason.
///
/// Files are opened for writing (without truncation) and directories are
/// probed with a temporary file; both retry briefly for transient failures.
pub(crate) fn check_writable(path: &Path) -> io::Result<()> {
    if path.is_file() {
        let mut last_error = None;
        for retry in 0..10 {
            if retry > 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }

            match std::fs::OpenOptions::new().write(true).open(path) {
                Ok(file) => {
                    drop(file);
                    return Ok(());
                }
                Err(error) => last_error = Some(error),
            }
        }
        return Err(last_error.expect("the retry loop always runs at least once"));
    }

    if path.is_dir() {
        let mut test_file = path.join("write_test");

        let mut count = 0;
        while test_file.exists() {
            test_file.set_extension(count.to_string());
            count += 1;

            if count > 100 {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "could not find an unused test file name in `{}`",
                        path.display()
                    ),
                ));
            }
        }

        let mut last_error = None;
        for retry in 0..10 {
            if retry > 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }

            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&test_file)
            {
                Ok(file) => {
                    drop(file);
                    // Creation already proved the directory writable. Retry
                    // only the cleanup: a vanished probe file is success, and
                    // a persistent failure means the probe file still exists,
                    // so retrying creation could only report that instead.
                    let mut cleanup_error = None;
                    for attempt in 0..10 {
                        if attempt > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        match std::fs::remove_file(&test_file) {
                            Ok(()) => return Ok(()),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                return Ok(());
                            }
                            Err(error) => cleanup_error = Some(error),
                        }
                    }
                    return Err(
                        cleanup_error.expect("the retry loop always runs at least once")
                    );
                }
                Err(error) => last_error = Some(error),
            }
        }
        return Err(last_error.expect("the retry loop always runs at least once"));
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "`{}` does not exist or is neither a file nor a directory",
            path.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::check_writable;
    use std::fs;
    use std::io::{ErrorKind, Write};

    #[test]
    fn writable_directory_is_ok_and_leaves_no_test_file() {
        // GIVEN a writable directory
        let tmp_dir = tempfile::tempdir().expect("temp directory is created");

        // WHEN checking that it is writable
        // THEN the check succeeds and no probe file is left behind
        check_writable(tmp_dir.path()).expect("directory is writable");
        assert_eq!(
            fs::read_dir(tmp_dir.path())
                .expect("directory contents are read")
                .count(),
            0
        );
    }

    #[test]
    fn writable_file_is_ok_and_leaves_content_unchanged() {
        // GIVEN a writable file with content
        let mut temp_file = tempfile::NamedTempFile::new().expect("temp file is created");
        temp_file.write_all(b"keep me").expect("content is written");

        // WHEN checking that it is writable
        // THEN the check succeeds
        // AND the content is unchanged
        check_writable(temp_file.path()).expect("file is writable");
        assert_eq!(
            fs::read_to_string(temp_file.path()).expect("content is read back"),
            "keep me"
        );
    }

    #[test]
    fn directory_with_existing_test_file_is_ok_and_preserves_it() {
        // GIVEN a writable directory already containing a `write_test` file
        let tmp_dir = tempfile::tempdir().expect("temp directory is created");
        let existing = tmp_dir.path().join("write_test");
        fs::write(&existing, "keep me").expect("existing test file is created");

        // WHEN checking that the directory is writable
        // THEN the check succeeds using a different probe name
        // AND the existing file is preserved with no probe file left behind
        check_writable(tmp_dir.path()).expect("directory is writable");
        assert_eq!(
            fs::read_to_string(&existing).expect("content is read back"),
            "keep me"
        );
        let remaining: Vec<_> = fs::read_dir(tmp_dir.path())
            .expect("directory contents are read")
            .map(|entry| {
                entry
                    .expect("directory entry is read")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(remaining, ["write_test"]);
    }

    #[test]
    fn missing_path_reports_not_found() {
        // GIVEN a path that does not exist
        let tmp_dir = tempfile::tempdir().expect("temp directory is created");
        let missing = tmp_dir.path().join("missing");

        // WHEN checking that it is writable
        // THEN the failure reports that the path was not found
        let error = check_writable(&missing).expect_err("missing path is not writable");
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unwritable_file_reports_the_failure_reason() {
        use std::os::unix::fs::PermissionsExt;

        // GIVEN a read-only file
        let temp_file = tempfile::NamedTempFile::new().expect("temp file is created");
        let path = temp_file.path().to_path_buf();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444))
            .expect("file is made read-only");

        // WHEN the process can still open it for writing (e.g. as root)
        // THEN permission bits say nothing about this process, so skip
        if fs::OpenOptions::new().write(true).open(&path).is_ok() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
            return;
        }

        // WHEN checking that it is writable
        // THEN the failure reason is reported instead of a bare false
        let error = check_writable(&path).expect_err("read-only file is not writable");
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);

        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o644));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unwritable_directory_reports_the_failure_reason() {
        use std::os::unix::fs::PermissionsExt;

        // GIVEN a read-only directory
        let tmp_dir = tempfile::tempdir().expect("temp directory is created");
        let path = tmp_dir.path().to_path_buf();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555))
            .expect("directory is made read-only");

        // WHEN the process can still create a file in it (e.g. as root)
        // THEN permission bits say nothing about this process, so skip
        let probe = path.join("write_test");
        if fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok()
        {
            let _ = fs::remove_file(&probe);
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
            return;
        }

        // WHEN checking that it is writable
        // THEN the failure reason is reported instead of a bare false
        let error = check_writable(&path).expect_err("read-only directory is not writable");
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);

        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    }
}
