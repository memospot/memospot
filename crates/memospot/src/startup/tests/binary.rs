use super::super::*;
use super::support::*;

#[test]
fn configured_binary_path_resolves_like_recovery() {
    // GIVEN a configured binary path padded with whitespace and a
    // redundant segment, pointing at an existing file
    let fixture = fixture();
    let custom = fixture.dir.path().join("custom-memos");
    fs::write(&custom, b"custom").expect("custom binary");
    make_executable(&custom);
    let padded = format!(
        "  {}  ",
        fixture
            .dir
            .path()
            .join("sub")
            .join("..")
            .join("custom-memos")
            .display()
    );
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(padded);
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the plan uses the trimmed, absolutized configured binary,
    // the same resolution recovery applies to previous settings
    assert_eq!(plan.runtime.paths.memos_bin, custom);
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::Managed {
            url: "http://localhost:5230/".to_string()
        }
    );
}

#[test]
fn missing_configured_binary_path_reports_invalid_binary_instead_of_falling_back() {
    // GIVEN a configured binary path that does not exist, while a
    // fallback binary exists in the current working directory
    let fixture = fixture();
    let missing = fixture.dir.path().join("missing-memos");
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(missing.to_string_lossy().to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target reports the configured path instead of using the
    // binary found during search
    assert_eq!(plan.runtime.paths.memos_bin, missing);
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: missing.to_string_lossy().into_owned()
        }
    );
}

#[cfg(unix)]
#[test]
fn configured_binary_path_that_is_not_executable_reports_invalid_binary() {
    // GIVEN a configured binary path pointing at a non-executable file
    let fixture = fixture();
    let binary = fixture.dir.path().join("not-executable-memos");
    fs::write(&binary, b"binary").expect("binary file");
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(binary.to_string_lossy().to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target reports the configured path as an invalid binary
    assert_eq!(plan.runtime.paths.memos_bin, binary);
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: binary.to_string_lossy().into_owned()
        }
    );
}

#[test]
fn configured_binary_path_that_is_a_directory_reports_invalid_binary() {
    // GIVEN a configured binary path pointing at a directory
    let fixture = fixture();
    let directory = fixture.dir.path().join("not-a-binary");
    fs::create_dir_all(&directory).expect("binary directory");
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(directory.to_string_lossy().to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target reports the configured directory
    assert_eq!(plan.runtime.paths.memos_bin, directory);
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: directory.to_string_lossy().into_owned()
        }
    );
}

#[test]
fn unresolvable_configured_binary_path_reports_configured_value() {
    // GIVEN a configured path whose user home cannot be expanded
    let fixture = fixture();
    let configured = "~memospot-missing-user-378/memos";
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(configured.to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target reports the configured value
    assert_eq!(plan.runtime.paths.memos_bin, PathBuf::from(configured));
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: configured.to_string()
        }
    );
}

#[test]
fn blocked_recovery_does_not_abort_invalid_binary_startup() {
    // GIVEN blocked orphan recovery and an invalid configured binary
    // on a managed target
    let fixture = fixture();
    let missing = fixture.dir.path().join("missing-memos");
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(missing.to_string_lossy().to_string());
    let ports = blocked_ports(config);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target reports the invalid binary instead of aborting
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: missing.to_string_lossy().into_owned()
        }
    );
}

#[test]
fn unmanaged_responder_with_invalid_binary_is_discarded() {
    // GIVEN an unmanaged responder and an invalid configured binary
    // on a managed target
    let fixture = fixture();
    let missing = fixture.dir.path().join("missing-memos");
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some(missing.to_string_lossy().to_string());
    let ports = unmanaged_ports(config, |_| Some(4243));

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN no port warning is preserved because no server will spawn
    assert_eq!(plan.unmanaged_responder_port, None);
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::InvalidBinary {
            path: missing.to_string_lossy().into_owned()
        }
    );
}

#[test]
fn blank_configured_binary_path_falls_back_to_search() {
    // GIVEN a blank configured binary path
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memos.binary_path = Some("   ".to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the binary from the search locations is used
    assert_eq!(plan.runtime.paths.memos_bin, fixture.memos_bin);
}
