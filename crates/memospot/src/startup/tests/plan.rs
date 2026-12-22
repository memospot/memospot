use super::super::*;
use super::support::*;

#[test]
fn managed_plan_persists_resolved_port_and_stamps_updater() {
    // GIVEN a configured port that the probe replaces with a free one
    let fixture = fixture();
    let config = config_with_port(5230);
    let ports = stub_ports(config.clone(), |_| Some(4243));

    // WHEN startup resolves in release mode
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    // THEN the whole plan carries the persisted port, the initial
    // config untouched, and the updater timestamp stamped in current
    let mut effective_memos = config.memos.clone();
    effective_memos.port = Some(4243);
    let mut current_config = config.clone();
    current_config.memos.port = Some(4243);
    current_config.memospot.updater.last_check = Some(NOW_SECS);
    let expected = StartupPlan {
        runtime: RuntimeContext {
            paths: expected_paths(&fixture, "memos_prod.db"),
            active_server: ActiveServer {
                target: ServerTarget::Managed {
                    url: "http://localhost:4243/".to_string(),
                },
                user_agent: USER_AGENT.to_string(),
            },
            memos: effective_memos,
        },
        initial_config: config,
        current_config,
        updater_due: true,
        updater_journal: crate::startup::UpdaterJournalPlan::None,
        main_title: "Memospot".to_string(),
        unmanaged_responder_port: None,
    };
    assert_eq!(plan, expected);
}

#[test]
fn debug_plan_never_persists_the_overridden_port() {
    // GIVEN a configured port and debug mode (override adds one)
    let fixture = fixture();
    let config = config_with_port(5230);
    let ports = stub_ports(config.clone(), Some);

    // WHEN startup resolves in debug mode
    let plan = resolve(inputs(&fixture, ports, true, false)).expect("plan");

    // THEN the effective port moved but the current config kept the
    // configured port, and the title carries the debug suffix
    let mut effective_memos = config.memos.clone();
    effective_memos.mode = Some("demo".to_string());
    effective_memos.demo = Some(true);
    effective_memos.port = Some(5231);
    let mut current_config = config.clone();
    current_config.memospot.updater.last_check = Some(NOW_SECS);
    let expected = StartupPlan {
        runtime: RuntimeContext {
            paths: expected_paths(&fixture, "memos_demo.db"),
            active_server: ActiveServer {
                target: ServerTarget::Managed {
                    url: "http://localhost:5231/".to_string(),
                },
                user_agent: USER_AGENT.to_string(),
            },
            memos: effective_memos,
        },
        initial_config: config,
        current_config,
        updater_due: true,
        updater_journal: crate::startup::UpdaterJournalPlan::None,
        main_title: "Memospot - DEBUG".to_string(),
        unmanaged_responder_port: None,
    };
    assert_eq!(plan, expected);
}
