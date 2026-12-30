use littledors_runtime::device::{Detection, Sensor};
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND, UNSUPPORTED, device as wire};

const OWNER: u32 = 7;
const OTHER: u32 = 8;

fn call(
    sensor: &mut Sensor,
    owner: u32,
    op: u8,
    generation: u32,
    argument: u32,
) -> Result<[u32; 6], i32> {
    sensor.dispatch(
        owner,
        &wire::request(op, wire::VIRTUAL_SENSOR, generation, argument),
    )
}

#[test]
fn detection_contract_and_fault() {
    let mut sensor = Sensor::new();
    let enumerate = wire::request(wire::ENUMERATE, 0, 0, 0);
    assert_eq!(sensor.dispatch(OWNER, &enumerate), Err(NOT_FOUND));
    sensor.detect(Detection::Fault);
    assert_eq!(sensor.dispatch(OWNER, &enumerate).unwrap()[4], wire::FAULT);
    assert_eq!(call(&mut sensor, OWNER, wire::ACQUIRE, 0, 0), Err(IO));
    sensor.detect(Detection::Ready);
    assert_eq!(
        sensor.dispatch(OWNER, &enumerate).unwrap(),
        [1, 5, 1, 1, 1, 1]
    );
    for (offset, value, error) in [(0, 2, UNSUPPORTED), (1, 1, UNSUPPORTED), (3, 1, INVALID)] {
        let mut bad = enumerate;
        bad[offset] = value;
        assert_eq!(sensor.dispatch(OWNER, &bad), Err(error));
    }
    let generation = call(&mut sensor, OWNER, wire::ACQUIRE, 0, 0).unwrap()[0];
    let ticket = call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE).unwrap()[0];
    sensor.complete(Err(IO));
    assert_eq!(sensor.dispatch(OWNER, &enumerate).unwrap()[4], wire::FAULT);
    let failed = call(&mut sensor, OWNER, wire::POLL, generation, ticket);
    let rejected = call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE);
    assert_eq!((failed, rejected), (Err(IO), Err(IO)));
}

#[test]
fn ownership_queue_cancel_and_completion() {
    let mut sensor = Sensor::new();
    sensor.detect(Detection::Ready);
    let generation = call(&mut sensor, OWNER, wire::ACQUIRE, 0, 0).unwrap()[0];
    assert_eq!(
        call(&mut sensor, OWNER, wire::SUBMIT, generation, 9),
        Err(UNSUPPORTED)
    );
    let first = call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE).unwrap()[0];
    for (op, argument) in [
        (wire::SUBMIT, wire::SAMPLE),
        (wire::POLL, first),
        (wire::CANCEL, first),
        (wire::RELEASE, 0),
    ] {
        assert_eq!(
            call(&mut sensor, OTHER, op, generation, argument),
            Err(INVALID)
        );
    }
    let pending = call(&mut sensor, OWNER, wire::POLL, generation, first);
    let full = call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE);
    assert_eq!((pending, full), (Err(BUSY), Err(BUSY)));
    call(&mut sensor, OWNER, wire::CANCEL, generation, first).unwrap();
    assert!(!sensor.pending());
    sensor.complete(Ok(999));
    let cancelled = call(&mut sensor, OWNER, wire::POLL, generation, first).unwrap();
    assert_eq!(cancelled[0], wire::CANCELLED);
    let second = call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE).unwrap()[0];
    assert_ne!(second, first);
    assert!(sensor.pending());
    sensor.complete(Ok(123));
    let complete = call(&mut sensor, OWNER, wire::POLL, generation, second).unwrap();
    assert_eq!(complete[1], 123);
    let consumed = call(&mut sensor, OWNER, wire::POLL, generation, second);
    assert_eq!(consumed, Err(INVALID));
}

#[test]
fn retirement_requires_stop_confirmation() {
    for quiet in [true, false] {
        let mut sensor = Sensor::new();
        sensor.detect(Detection::Ready);
        let generation = call(&mut sensor, OWNER, wire::ACQUIRE, 0, 0).unwrap()[0];
        call(&mut sensor, OWNER, wire::SUBMIT, generation, wire::SAMPLE).unwrap();
        sensor.retire(OTHER);
        assert!(sensor.pending());
        sensor.retire(OWNER);
        assert!(sensor.stopping());
        assert!(!sensor.pending());
        assert_eq!(call(&mut sensor, OTHER, wire::ACQUIRE, 0, 0), Err(BUSY));
        sensor.acknowledge_stop(quiet);
        if quiet {
            let new_generation = call(&mut sensor, OTHER, wire::ACQUIRE, 0, 0).unwrap()[0];
            assert_ne!(new_generation, generation);
            let stale = call(&mut sensor, OTHER, wire::SUBMIT, generation, wire::SAMPLE);
            let fresh = call(
                &mut sensor,
                OTHER,
                wire::SUBMIT,
                new_generation,
                wire::SAMPLE,
            );
            assert_eq!(stale, Err(INVALID));
            assert!(fresh.is_ok());
        } else {
            sensor.acknowledge_stop(true);
            sensor.detect(Detection::Ready);
            let info = call(&mut sensor, OWNER, wire::DESCRIBE, 0, 0).unwrap();
            assert_eq!(info[4], wire::QUARANTINED);
            assert_eq!(call(&mut sensor, OTHER, wire::ACQUIRE, 0, 0), Err(IO));
        }
    }
}
