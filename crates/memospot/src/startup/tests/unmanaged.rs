use super::super::*;
use super::support::*;

#[test]
fn unmanaged_responder_with_managed_target_preserved_in_plan() {
    // GIVEN an unmanaged responder on the previous port and a
    // managed target that resolves to a different port
    let fixture = fixture();
    let ports = unmanaged_ports(config_with_port(5230), |_| Some(4243));

    // WHEN startup resolves THEN the plan carries the previous
    // port for the caller's warning alongside the new port
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    assert_eq!(plan.unmanaged_responder_port, Some(5230));
    assert_eq!(plan.runtime.memos.port, Some(4243));
}

#[test]
fn unmanaged_responder_with_same_port_discarded() {
    // GIVEN an unmanaged responder on a port the probe then
    // reuses, as when the responder exited between recovery and
    // the probe
    let fixture = fixture();
    let ports = unmanaged_ports(config_with_port(5230), Some);

    // WHEN startup resolves THEN no warning is preserved: there
    // is no drift to report
    let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

    assert_eq!(plan.unmanaged_responder_port, None);
    assert_eq!(plan.runtime.memos.port, Some(5230));
}
