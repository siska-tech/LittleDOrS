use littledors_runtime::{
    ipc::{Descriptor, Ring},
    lifecycle::{Lifecycle, State},
};
use littledors_sdk::BUSY;

#[test]
fn both_directions_preserve_order_with_concurrent_producers_and_consumers() {
    let requests = Ring::<8>::new();
    let responses = Ring::<8>::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for sequence in 0..65_536 {
                let request = Descriptor {
                    sequence,
                    length: 256,
                    owner: 5,
                    generation: 9,
                    ..Descriptor::EMPTY
                };
                // Core 0 is the only request producer and response consumer.
                while unsafe { requests.push(request) } == Err(BUSY) {
                    std::thread::yield_now();
                }
                loop {
                    if let Some(response) = unsafe { responses.pop() } {
                        assert_eq!(
                            response,
                            Descriptor {
                                ready_us: sequence + 1,
                                ..request
                            }
                        );
                        break;
                    }
                    std::thread::yield_now();
                }
            }
        });
        scope.spawn(|| {
            for expected in 0..65_536 {
                // Core 1 is the only request consumer and response producer.
                let request = loop {
                    if let Some(request) = unsafe { requests.pop() } {
                        break request;
                    }
                    std::thread::yield_now();
                };
                assert_eq!(request.sequence, expected);
                assert_eq!(request.length, 256);
                let completion = Descriptor {
                    ready_us: expected + 1,
                    ..request
                };
                while unsafe { responses.push(completion) } == Err(BUSY) {
                    std::thread::yield_now();
                }
            }
        });
    });
}

#[test]
fn full_queue_and_notification_do_not_retire_a_generation_or_a_busy_bus_master() {
    let requests = Ring::<2>::new();
    let mut life = Lifecycle::new();
    let owner = life.begin(5).unwrap();
    assert!(life.ready(owner));
    let grant = Descriptor {
        owner: owner.owner,
        generation: owner.generation,
        region: 1,
        length: 256,
        ..Descriptor::EMPTY
    };
    unsafe {
        requests.push(grant).unwrap();
        requests
            .push(Descriptor {
                sequence: 1,
                ..grant
            })
            .unwrap();
        assert_eq!(requests.push(grant), Err(BUSY));
    }
    assert!(life.stop(owner));
    // Queue saturation and a delayed notification convey no ACK.
    assert_eq!(life.begin(8), Err(BUSY));
    // CPU ACK arrived but the modeled DMA owner can still access memory.
    assert!(life.stopped(owner, false));
    assert_eq!(life.state(), State::Quarantined(owner));
    assert_eq!(life.begin(8), Err(BUSY));
    assert!(!life.stopped(owner, true));
    unsafe { assert_eq!(requests.pop(), Some(grant)) };

    let mut restarted = Lifecycle::new();
    let next = restarted.begin(8).unwrap();
    assert!(grant.validate(next, &[(1, 256)]).is_err());
}
