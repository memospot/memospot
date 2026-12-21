use super::super::*;
use super::support::*;
use crate::managed_server::RecoveryClearKind;
use std::sync::{Arc, Mutex};

#[test]
fn recovery_runs_before_probe_with_effective_settings() {
    // GIVEN debug mode, where the effective port differs from the file
    let fixture = fixture();
    let config = config_with_port(5230);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let recovery_calls = calls.clone();
    let probe_calls = calls.clone();
    let ports = Ports {
        load_config: Box::new(move |_| Ok(config.clone())),
        find_free_port: Box::new(move |preferred| {
            probe_calls
                .lock()
                .expect("calls lock")
                .push("probe".to_string());
            Some(preferred)
        }),
        recover_orphaned: Box::new(move |memos: &Memos| {
            recovery_calls
                .lock()
                .expect("calls lock")
                .push(format!("recover:{}", memos.port.unwrap_or_default()));
            RecoveryOutcome::Clear(RecoveryClearKind::NoRecord)
        }),
    };

    // WHEN startup resolves
    let _plan = resolve(inputs(&fixture, ports, true, false)).expect("plan");

    // THEN recovery saw the debug-overridden port before the probe ran
    assert_eq!(
        *calls.lock().expect("calls lock"),
        vec!["recover:5231".to_string(), "probe".to_string()]
    );
}

#[test]
fn config_load_error_propagates_verbatim() {
    // GIVEN a config adapter that reports a directory at the config path
    let fixture = fixture();
    let ports = Ports {
        load_config: Box::new(|path: &Path| {
            Err(StartupError::ConfigIsDirectory {
                path: path.to_path_buf(),
            })
        }),
        find_free_port: Box::new(Some),
        recover_orphaned: Box::new(|_| RecoveryOutcome::Clear(RecoveryClearKind::NoRecord)),
    };

    // WHEN startup resolves
    let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

    // THEN the adapter's variant surfaces unchanged
    assert_eq!(
        error,
        StartupError::ConfigIsDirectory {
            path: fixture.memospot_data.join("memospot.yaml")
        }
    );
}

#[test]
fn data_path_that_is_a_file_fails_resolution() {
    // GIVEN a regular file where the data directory must be created
    let fixture = fixture();
    fs::write(&fixture.memospot_data, b"not a directory").expect("data file");
    let ports = stub_ports(config_with_port(5230), Some);

    // WHEN startup resolves
    let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

    // THEN resolution fails with the is-a-file variant
    assert_eq!(
        error,
        StartupError::DataDirectoryIsFile {
            path: fixture.memospot_data
        }
    );
}

#[test]
fn missing_custom_memos_data_directory_fails_resolution() {
    // GIVEN a configured custom Memos data directory that does not exist
    let fixture = fixture();
    let mut config = config_with_port(5230);
    let custom = fixture.dir.path().join("custom-missing");
    config.memos.data = Some(custom.to_string_lossy().to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

    // THEN resolution fails with the unresolvable-directory variant
    assert_eq!(
        error,
        StartupError::CustomMemosDataDirectory { path: custom }
    );
}

#[test]
fn blocked_recovery_aborts_managed_startup() {
    // GIVEN a verified orphan that survived recovery and a
    // managed target
    let fixture = fixture();
    let ports = blocked_ports(config_with_port(5230));

    // WHEN startup resolves THEN it fails closed with the
    // orphan's port, PID, executable, and the config path
    let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

    assert_eq!(
        error,
        StartupError::OrphanedServerUnterminable {
            port: 5230,
            pid: 4242,
            executable: PathBuf::from("/opt/memos/custom-memos"),
            config_path: fixture.memospot_data.join("memospot.yaml"),
        }
    );
}

#[test]
fn exhausted_port_probe_fails_resolution() {
    // GIVEN a probe that finds no free port
    let fixture = fixture();
    let ports = stub_ports(config_with_port(5230), |_| None);

    // WHEN startup resolves
    let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

    // THEN resolution fails with the no-free-port variant
    assert_eq!(error, StartupError::NoFreePort);
}
