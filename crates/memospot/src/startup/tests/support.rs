//! Shared fixtures and port stubs for the startup suites.

use super::super::*;
use crate::managed_server::RecoveryClearKind;
use tempfile::TempDir;

pub(super) const NOW_SECS: u64 = 2_000_000_000;
pub(super) const USER_AGENT: &str = "Mozilla/5.0 (x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Memospot/1.2.3";

pub(super) struct Fixture {
    pub(super) dir: TempDir,
    pub(super) memospot_data: PathBuf,
    pub(super) memospot_cwd: PathBuf,
    pub(super) memos_bin: PathBuf,
}

pub(super) fn fixture() -> Fixture {
    let dir = TempDir::new().expect("tempdir");
    let memospot_cwd = dir.path().join("cwd");
    fs::create_dir_all(&memospot_cwd).expect("cwd");
    let binary_name = if cfg!(windows) { "memos.exe" } else { "memos" };
    let memos_bin = memospot_cwd.join(binary_name);
    fs::write(&memos_bin, b"fixture").expect("binary fixture");
    Fixture {
        memospot_data: dir.path().join("memospot-data"),
        memospot_cwd,
        memos_bin,
        dir,
    }
}

pub(super) fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("executable permissions");
    }
    #[cfg(not(unix))]
    let _ = path;
}

pub(super) fn config_with_port(port: u16) -> Config {
    let mut config = Config::default();
    config.memos.normalize();
    config.memos.port = Some(port);
    config
}

pub(super) fn stub_ports(
    config: Config,
    probe: impl Fn(u16) -> Option<u16> + Send + 'static,
) -> Ports {
    Ports {
        load_config: Box::new(move |_| Ok(config.clone())),
        find_free_port: Box::new(probe),
        recover_orphaned: Box::new(|_| RecoveryOutcome::Clear(RecoveryClearKind::NoRecord)),
    }
}

pub(super) fn blocked_ports(config: Config) -> Ports {
    Ports {
        load_config: Box::new(move |_| Ok(config.clone())),
        find_free_port: Box::new(Some),
        recover_orphaned: Box::new(|_| RecoveryOutcome::Blocked {
            pid: 4242,
            port: 5230,
            executable: PathBuf::from("/opt/memos/custom-memos"),
        }),
    }
}

pub(super) fn unmanaged_ports(
    config: Config,
    probe: impl Fn(u16) -> Option<u16> + Send + 'static,
) -> Ports {
    Ports {
        load_config: Box::new(move |_| Ok(config.clone())),
        find_free_port: Box::new(probe),
        recover_orphaned: Box::new(|_| RecoveryOutcome::UnmanagedResponder { port: 5230 }),
    }
}

pub(super) fn inputs(
    fixture: &Fixture,
    ports: Ports,
    is_debug: bool,
    is_flatpak: bool,
) -> StartupInputs {
    StartupInputs {
        memospot_data: fixture.memospot_data.clone(),
        memospot_cwd: fixture.memospot_cwd.clone(),
        app_version: "1.2.3".to_string(),
        now_secs: NOW_SECS,
        is_flatpak,
        is_debug,
        ports,
    }
}

pub(super) fn expected_paths(fixture: &Fixture, db_name: &str) -> RuntimePaths {
    RuntimePaths {
        memos_bin: fixture.memos_bin.clone(),
        memos_data: fixture.memospot_data.clone(),
        memos_db_file: fixture.memospot_data.join(db_name),
        memospot_config_file: fixture.memospot_data.join("memospot.yaml"),
        memospot_cwd: fixture.memospot_cwd.clone(),
        memospot_data: fixture.memospot_data.clone(),
    }
}
