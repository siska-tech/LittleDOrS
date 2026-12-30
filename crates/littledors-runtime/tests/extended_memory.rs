use littledors_runtime::extended_memory::{ExtendedMemory, Failure, Fault, host::VirtualPsram};

#[test]
fn capacities_and_owner_lifetimes() {
    for capacity in [1, 2, 4, 8, 16].map(|mib| mib * 1024 * 1024) {
        let mut storage = vec![0x55; capacity as usize];
        let mut memory =
            ExtendedMemory::<_, 8>::new(VirtualPsram::new(&mut storage, None), capacity).unwrap();
        memory.start().unwrap();
        assert_eq!(memory.allocate(1, capacity + 1, 8), Err(Failure::NoMemory));
        assert_eq!(memory.allocate(1, 1, 3), Err(Failure::Invalid));
        assert_eq!(memory.allocate(1, u32::MAX, 8), Err(Failure::NoMemory));
        let left = memory.allocate(1, 8, 8).unwrap().token();
        let right = memory.allocate(2, capacity - 8, 8).unwrap().token();
        assert_eq!(memory.info().accounting.free.total, 0);
        assert_eq!(memory.release(2, left), Err(Failure::Invalid));
        assert_eq!(memory.write(1, left, u32::MAX, &[0]), Err(Failure::Invalid));
        memory.write(2, right, capacity - 11, &[1, 2, 3]).unwrap();
        assert_eq!(
            memory.write(2, right, capacity - 10, &[1, 2, 3]),
            Err(Failure::Invalid)
        );
        memory.retire_owner(1, true);
        assert_eq!(memory.release(1, left), Err(Failure::Invalid));
        let mut tail = [0; 3];
        memory.read(2, right, capacity - 11, &mut tail).unwrap();
        assert_eq!(tail, [1, 2, 3]);
        assert!(memory.stop());
        let stopped = memory.info();
        assert_eq!(stopped.capacity, capacity);
        assert_eq!(stopped.capabilities, 0);
        assert_eq!(stopped.accounting.free.total, capacity);
        assert_eq!(stopped.accounting.free.largest, capacity);
        assert_eq!(stopped.accounting.quarantined, 0);
        assert_eq!(memory.largest_reservable(stopped.accounting), 0);
        assert_eq!(memory.allocate(2, 8, 8), Err(Failure::Unavailable));
        assert_eq!(memory.validate(2, right), Err(Failure::Unavailable));
        memory.start().unwrap();
        assert_eq!(memory.validate(2, right), Err(Failure::Invalid));
        let all = memory.allocate(2, capacity, 4096).unwrap().token();
        assert_ne!(all, right);
        memory.read(2, all, capacity - 3, &mut tail).unwrap();
        assert_eq!(tail, [0; 3]);
    }
}

#[test]
fn fragmentation_and_repeated_reuse() {
    let mut storage = [0; 128];
    let mut memory =
        ExtendedMemory::<_, 4>::new(VirtualPsram::new(&mut storage, None), 128).unwrap();
    memory.start().unwrap();
    let first = memory.allocate(1, 7, 8).unwrap().token();
    let second = memory.allocate(2, 64, 64).unwrap().token();
    assert_eq!(memory.info().accounting.free.largest, 56);
    assert_eq!(memory.info().accounting.allocated, 72);
    assert_eq!(memory.used_bytes(), 71);
    memory.retire_owner(1, false);
    memory.release(2, second).unwrap();
    for _ in 0..10_000 {
        let token = memory.allocate(2, 120, 8).unwrap().token();
        assert_ne!(token, first);
        memory.release(2, token).unwrap();
    }
    assert_eq!(memory.info().accounting.quarantined, 8);
    assert_eq!(memory.used_bytes(), 0);
    assert_eq!(memory.allocate(1, 128, 8), Err(Failure::NoMemory));
}

#[test]
fn reports_exact_prefix_and_stops_on_uncertain_access() {
    for quiet in [true, false] {
        let mut storage = [0; 256];
        let fault = Fault {
            completed: 128 + 67,
            quiet,
        };
        let mut memory =
            ExtendedMemory::<_, 4>::new(VirtualPsram::new(&mut storage, Some(fault)), 256).unwrap();
        memory.start().unwrap();
        let token = memory.allocate(1, 128, 8).unwrap().token();
        let failure = Fault {
            completed: 67,
            quiet,
        };
        assert_eq!(
            memory.fill(1, token, 0, 128, 7),
            Err(Failure::Transfer(failure))
        );
        if quiet {
            let mut data = [0; 128];
            memory.read(1, token, 0, &mut data).unwrap();
            assert_eq!(data[..67], [7; 67]);
            assert_eq!(data[67..], [0; 61]);
        } else {
            assert_eq!(memory.info().capabilities, 0);
            assert_eq!(memory.info().accounting.quarantined, 128);
            memory.start().unwrap();
            assert_eq!(memory.validate(1, token), Err(Failure::Invalid));
            assert_eq!(memory.allocate(2, 136, 8), Err(Failure::NoMemory));
        }
    }
}

#[test]
fn capacity_mismatch_stays_offline() {
    let mut storage = [0; 64];
    let mut memory =
        ExtendedMemory::<_, 4>::new(VirtualPsram::new(&mut storage, None), 128).unwrap();
    assert_eq!(memory.start(), Err(Failure::Unavailable));
    assert_eq!(memory.info().capabilities, 0);
    assert_eq!(memory.allocate(1, 8, 8), Err(Failure::Unavailable));
}

#[test]
fn wire_round_trip_and_partial_read() {
    use littledors_sdk::{INVALID, NO_RESOURCE, extended_memory as wire};

    let mut storage = [0; 128];
    let fault = Fault {
        completed: 64 + 9 + 4,
        quiet: true,
    };
    let mut memory =
        ExtendedMemory::<_, 4>::new(VirtualPsram::new(&mut storage, Some(fault)), 128).unwrap();
    memory.start().unwrap();
    let mut version = [0; 2];
    assert_eq!(memory.dispatch(1, wire::DISCOVER, &[], &mut version), 2);
    assert_eq!(version, wire::VERSION);
    let mut token = [0; 4];
    assert_eq!(
        memory.dispatch(1, wire::ALLOCATE, &[129, 0, 0, 0, 8, 0, 0, 0], &mut token),
        NO_RESOURCE
    );
    assert_eq!(
        memory.dispatch(1, wire::ALLOCATE, &[64, 0, 0, 0, 8, 0, 0, 0], &mut token),
        4
    );
    let mut input = [0; 17];
    input[..4].copy_from_slice(&token);
    input[4] = 3;
    input[8..].copy_from_slice(b"123456789");
    let mut output = [0xff; 17];
    assert_eq!(
        memory.dispatch(2, wire::WRITE, &input, &mut output[..8]),
        INVALID
    );
    assert_eq!(memory.dispatch(1, wire::WRITE, &input, &mut output[..8]), 8);
    assert_eq!(memory.dispatch(1, wire::READ, &input[..8], &mut output), 12);
    assert_eq!(&output[..8], &[4, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(&output[8..12], b"1234");
    assert_eq!(&output[12..], &[0xff; 5]);
    assert_eq!(memory.dispatch(1, wire::READ, &input[..8], &mut output), 17);
    assert_eq!(&output[8..], b"123456789");
    assert_eq!(memory.dispatch(1, wire::RELEASE, &token, &mut []), 0);
    assert_eq!(memory.dispatch(1, wire::RELEASE, &token, &mut []), INVALID);
}

#[test]
#[ignore = "wall-clock measurement"]
fn measure_virtual_psram() {
    use std::{hint::black_box, mem::size_of_val, time::Instant};

    let capacity = 8 * 1024 * 1024;
    let mut storage = vec![0; capacity as usize];
    let mut memory =
        ExtendedMemory::<_, 16>::new(VirtualPsram::new(&mut storage, None), capacity).unwrap();
    let now = Instant::now();
    memory.start().unwrap();
    println!(
        "start {:?}, manager {} B",
        now.elapsed(),
        size_of_val(&memory)
    );
    let now = Instant::now();
    for _ in 0..100_000 {
        let token = memory.allocate(1, 64, 8).unwrap().token();
        memory.release(1, token).unwrap();
    }
    println!("100000 allocate+release (64 B) {:?}", now.elapsed());
    let token = memory.allocate(1, capacity, 8).unwrap().token();
    for size in [16, 4096] {
        let mut output = vec![0; size as usize];
        let input = vec![0x63; size as usize];
        for random in [false, true] {
            let mut state = 1u32;
            let now = Instant::now();
            for index in 0..100_000 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let offset = if random { state } else { index * size } % (capacity - size + 1);
                memory.write(1, token, offset, black_box(&input)).unwrap();
                memory
                    .read(1, token, offset, black_box(&mut output))
                    .unwrap();
            }
            println!(
                "100000 reads+writes {size} B random={random} {:?}",
                now.elapsed()
            );
        }
    }
}

#[test]
fn malformed_completion_and_unconfirmed_stop_fail_closed() {
    use littledors_runtime::extended_memory::Backend;
    use littledors_sdk::extended_memory as wire;

    struct Unquiet;
    impl Backend for Unquiet {
        fn start(&mut self) -> Result<u32, Fault> {
            Ok(128)
        }

        fn stop(&mut self) -> bool {
            false
        }

        fn read(&mut self, _: u32, _: &mut [u8]) -> Result<(), Fault> {
            Err(Fault {
                completed: usize::MAX,
                quiet: true,
            })
        }

        fn write(&mut self, _: u32, _: &[u8]) -> Result<(), Fault> {
            Ok(())
        }
    }

    let mut memory = ExtendedMemory::<_, 4>::new(Unquiet, 128).unwrap();
    memory.start().unwrap();
    let first = memory.allocate(1, 64, 8).unwrap().token();
    let second = memory.allocate(2, 64, 8).unwrap().token();
    let mut input = [0; 8];
    input[..4].copy_from_slice(&first.to_le_bytes());
    let mut output = [0; 9];
    assert_eq!(memory.dispatch(1, wire::READ, &input, &mut output), 8);
    assert_eq!(&output[..8], &[0, 0, 0, 0, 3, 0, 0, 0]);
    assert_eq!(memory.validate(2, second), Err(Failure::Unavailable));
    assert_eq!(memory.info().accounting.quarantined, 128);
    assert!(!memory.stop());
    assert_eq!(memory.start(), Err(Failure::Unavailable));
}
