//! Host-only lifecycle PoC for a single-threaded network service chain.

use littledors_runtime::services::{Error, Registry, Service};
use littledors_sdk::{DEINIT, EVENT, INIT, START};

#[test]
fn network_services_start_in_order_disable_on_event_failure_and_roll_back_init() {
    // WIFI, TCPIP, DNS, HTTPD. Use the present single-dependency registry.
    let chain = [4, 3, 2, 1].map(|id| Service {
        id,
        version: 1,
        resources: 1 << (id - 1),
        dependency: (id > 1).then_some((id - 1, 1)),
        timer_period: 1,
    });
    let mut registry = Registry::<4>::new();
    let mut events = Vec::new();
    registry
        .start(&chain, 0, |id, operation, _| {
            events.push((id, operation));
            0
        })
        .unwrap();
    assert_eq!(
        events,
        [
            (1, INIT),
            (1, START),
            (2, INIT),
            (2, START),
            (3, INIT),
            (3, START),
            (4, INIT),
            (4, START)
        ]
    );
    events.clear();
    let tick = registry.tick(1, |id, operation, _| {
        events.push((id, operation));
        if (id, operation) == (1, EVENT) { -6 } else { 0 }
    });
    assert_eq!(tick, Err(Error::Call(-6)));
    assert_eq!(
        registry.tick(2, |_, _, _| panic!("disabled")),
        Err(Error::Disabled)
    );

    let mut registry = Registry::<4>::new();
    let mut stopped = Vec::new();
    assert_eq!(
        registry.start(&chain, 0, |id, operation, _| {
            if operation == DEINIT {
                stopped.push(id);
            }
            if (id, operation) == (4, INIT) { -6 } else { 0 }
        }),
        Err(Error::Call(-6))
    );
    assert_eq!(stopped, [4, 3, 2, 1]);
    assert_eq!(registry.services().count(), 0);
}
