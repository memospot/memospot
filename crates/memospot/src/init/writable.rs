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
mod tests;
