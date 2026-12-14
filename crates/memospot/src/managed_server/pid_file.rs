//! PID file persistence for the Managed Memos server.
//!
//! One record per run: the process identity with the bound port and
//! executable, as JSON. Older bare-PID files still parse.

use super::ProcessIdentity;
use log::{debug, error, warn};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

/// Last known Managed Memos server, as persisted at spawn.
///
/// New files hold JSON with the process identity plus the bound port
/// and executable; older files hold a bare PID or `pid start_time`
/// and parse with no port or executable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RecordedServer {
    pub(super) pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) start_time: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) executable: Option<PathBuf>,
}

impl RecordedServer {
    pub(super) fn identity(&self) -> ProcessIdentity {
        ProcessIdentity {
            pid: self.pid,
            start_time: self.start_time,
        }
    }
}

/// Get the last known Managed Memos server.
///
/// Should return None if it had a graceful shutdown. Files written
/// by older versions hold a bare PID or `pid start_time`; those
/// parse with no port or executable.
pub(super) fn get_recorded_server(memospot_data: &Path) -> Option<RecordedServer> {
    let pid_file = memospot_data.join("memos.pid");
    if pid_file.is_file() {
        return match fs::read_to_string(&pid_file) {
            Ok(content) => match parse_pid_file(&content) {
                Some(record) => Some(record),
                None => {
                    warn!(
                        "failed to parse PID from file {pid_file:#?}: {:?}",
                        content.trim()
                    );
                    None
                }
            },
            Err(e) => {
                debug!("failed to read PID file {pid_file:#?}: {e}");
                None
            }
        };
    }
    debug!("PID file does not exist: {pid_file:#?}");
    None
}

fn parse_pid_file(content: &str) -> Option<RecordedServer> {
    if content.trim_start().starts_with('{') {
        let mut record: RecordedServer = serde_json::from_str(content).ok()?;
        if record.start_time == Some(0) {
            record.start_time = None;
        }
        if record.port == Some(0) {
            record.port = None;
        }
        if record
            .executable
            .as_ref()
            .is_some_and(|executable| executable.as_os_str().is_empty())
        {
            record.executable = None;
        }
        return Some(record);
    }
    let mut fields = content.split_whitespace();
    let pid = fields.next()?.parse::<u32>().ok()?;
    let start_time = match fields.next() {
        None => None,
        Some(field) => Some(field.parse::<u64>().ok()?),
    };
    if fields.next().is_some() {
        return None;
    }
    match start_time {
        Some(0) => None,
        start_time => Some(RecordedServer {
            pid,
            start_time,
            port: None,
            executable: None,
        }),
    }
}

/// Save the recorded Managed Memos server.
///
/// Stores the identity with the bound port and executable so a later
/// unclean shutdown can recover the orphan it actually spawned, even
/// when the configuration changed since. Only a single record is
/// ever stored.
pub(super) async fn save_pid_file(record: &RecordedServer, file_path: &Path) {
    if file_path.is_dir() {
        error!("unable to save pid file: provided file path is a directory");
        return;
    }

    let Ok(file_contents) = serde_json::to_string(record) else {
        warn!("unable to serialize pid file");
        return;
    };
    let time_start = tokio::time::Instant::now();

    let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(50));
    let mut last_error: String = "".into();
    loop {
        interval.tick().await;
        if time_start.elapsed() > tokio::time::Duration::from_secs(5) {
            warn!("timed out after 5 seconds while trying to write pid file");
            break;
        }

        let mut file = match tokio::fs::File::create(file_path).await {
            Ok(f) => f,
            Err(e) => {
                let error = e.to_string();
                if last_error != error {
                    warn!("unable to create pid file: {error}");
                    last_error = error;
                }
                continue;
            }
        };

        if let Err(e) = file.write_all(file_contents.as_bytes()).await {
            let error = e.to_string();
            if last_error != error {
                warn!("unable to write pid file: {error}");
                last_error = error;
            }
            continue;
        }

        if let Err(e) = file.flush().await {
            let error = e.to_string();
            if last_error != error {
                warn!("unable to flush pid file: {error}");
                last_error = error;
            }
            continue;
        }

        break;
    }
}

pub(super) async fn remove_pid_file(memospot_data: &Path) {
    let pid_file = memospot_data.join("memos.pid");
    let time_start = tokio::time::Instant::now();
    let timeout = tokio::time::Duration::from_secs(5);

    let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(50));
    let mut last_error: String = "".into();
    loop {
        interval.tick().await;
        if time_start.elapsed() > timeout {
            warn!("timed out after 5 seconds while trying to remove pid file");
            break;
        }

        if let Err(e) = tokio::fs::remove_file(&pid_file).await {
            if e.kind() == std::io::ErrorKind::NotFound {
                debug!("pid file already gone");
                break;
            }
            let error = e.to_string();
            if last_error != error {
                warn!("unable to remove pid file: {error}");
                last_error = error;
            }
            continue;
        }
        debug!("pid file removed");
        break;
    }
}
