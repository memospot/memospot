use super::super::*;
use super::support::*;
use crate::remote::RemoteUrlErrorKind;

#[test]
fn remote_target_ignores_unusable_configured_binary_path() {
    // GIVEN a valid remote target and an invalid configured local binary path
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memospot.remote.enabled = Some(true);
    config.memospot.remote.url = Some("https://example.com".to_string());
    config.memos.binary_path = Some(
        fixture
            .dir
            .path()
            .join("missing-memos")
            .to_string_lossy()
            .into_owned(),
    );
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the remote target remains active
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::Remote {
            url: "https://example.com/".to_string()
        }
    );
}

#[test]
fn invalid_remote_resolves_to_recovery_plan_without_updater() {
    // GIVEN an enabled remote with an unparseable URL, in a sandbox
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memospot.remote.enabled = Some(true);
    config.memospot.remote.url = Some("not-a-url".to_string());
    let ports = stub_ports(config.clone(), Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, true)).expect("plan");

    // THEN the target is invalid, the title is plain, and no updater
    // timestamp was stamped
    let expected = StartupPlan {
        runtime: RuntimeContext {
            paths: expected_paths(&fixture, "memos_prod.db"),
            active_server: ActiveServer {
                target: ServerTarget::Invalid {
                    display: "<invalid URL>".to_string(),
                    reason: RemoteUrlErrorKind::MissingScheme,
                },
                user_agent: USER_AGENT.to_string(),
            },
            memos: config.memos.clone(),
        },
        initial_config: config.clone(),
        current_config: config,
        updater_due: false,
        updater_journal: crate::startup::UpdaterJournalPlan::None,
        main_title: "Memospot".to_string(),
        unmanaged_responder_port: None,
    };
    assert_eq!(plan, expected);
}

#[test]
fn remote_plan_carries_remote_title() {
    // GIVEN an enabled remote with a valid URL
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memospot.remote.enabled = Some(true);
    config.memospot.remote.url = Some("https://example.com".to_string());
    let ports = stub_ports(config, Some);

    // WHEN startup resolves
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the target is the remote URL and the title names its host
    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::Remote {
            url: "https://example.com/".to_string()
        }
    );
    assert_eq!(plan.main_title, "Memospot - example.com");
}

#[test]
fn blocked_recovery_does_not_abort_remote_startup() {
    // GIVEN a verified orphan that survived recovery and a
    // remote target, which never spawns a local server
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memospot.remote.enabled = Some(true);
    config.memospot.remote.url = Some("https://example.com".to_string());
    let ports = blocked_ports(config);

    // WHEN startup resolves THEN the plan still resolves to the
    // remote target
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    assert_eq!(
        plan.runtime.active_server.target,
        ServerTarget::Remote {
            url: "https://example.com/".to_string()
        }
    );
}

#[test]
fn unmanaged_responder_with_remote_target_discarded() {
    // GIVEN an unmanaged responder and a remote target, which
    // never spawns a local server
    let fixture = fixture();
    let mut config = config_with_port(5230);
    config.memospot.remote.enabled = Some(true);
    config.memospot.remote.url = Some("https://example.com".to_string());
    let ports = unmanaged_ports(config, |_| Some(4243));

    // WHEN startup resolves THEN no warning is preserved
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    assert_eq!(plan.unmanaged_responder_port, None);
}
