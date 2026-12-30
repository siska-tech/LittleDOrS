use littledors_runtime::{
    Error, HEADER, Module, Slot, checksum,
    services::{Error as ServiceError, Registry, Service},
};
use littledors_sdk::{DEINIT, EVENT, INIT, IPC, START, STOP};

fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn reseal(bytes: &mut [u8]) {
    let crc = checksum(bytes);
    put(bytes, 60, crc);
}

#[test]
fn ipc_name_normalizes_stem_without_accepting_paths() {
    use littledors_runtime::boot::CallName;

    for name in [b"USBHID".as_slice(), b"UsBhId.XSV"] {
        assert_eq!(CallName::parse(name).unwrap().as_str(), "usbhid.xsv");
    }
    for name in [
        b"".as_slice(),
        b".xsv",
        b"../timer",
        b"usb\0hid",
        &[b'x'; 61],
    ] {
        assert!(CallName::parse(name).is_none());
    }
}

fn relocatable() -> Vec<u8> {
    let mut bytes = vec![0; HEADER + 16];
    bytes[..12].copy_from_slice(b"LDM1\x01\x00\x40\x00\x01\x02\x01\x00");
    for (offset, value) in [
        (12, 1),
        (16, 0x2002_0000),
        (24, 2),
        (32, 8),
        (36, 4),
        (40, 128),
        (44, 144),
        (48, 76),
        (52, 4),
        (56, 80),
        (68, 0x2002_0001),
        (76, 4),
    ] {
        put(&mut bytes, offset, value);
    }
    bytes[HEADER..HEADER + 2].copy_from_slice(&[0x70, 0x47]); // BX LR
    reseal(&mut bytes);
    bytes
}

#[test]
fn compressed_module_verifies_private_table_before_relocation_and_scrubs_errors() {
    use littledors_runtime::{COMPRESSED_PREFIX, LoadPlan};

    let raw = relocatable();
    let header = raw[..HEADER].try_into().unwrap();
    let mut payload = vec![0xc0];
    payload.extend_from_slice(&raw[HEADER..]);
    let mut prefix = *b"LZDM\x01\x01\0\0\0\0\0\0";
    put(&mut prefix, 8, 13);
    let stored = COMPRESSED_PREFIX + HEADER + payload.len();
    let (plan, encoded) = LoadPlan::inspect_compressed(&prefix, header, stored).unwrap();
    let base = 0x2003_c000;
    let mut expected = [0; 144];
    let mut loaded = Module::parse(&raw)
        .unwrap()
        .load(&mut expected, base)
        .unwrap();
    assert_eq!(loaded.format, littledors_sdk::memory_inventory::RAM);
    loaded.format = littledors_sdk::memory_inventory::LZDM;
    let mut memory = [0xaa; 146];
    let place = |memory: &mut [u8], data: &[u8], interrupted: bool| {
        let mut cursor = 0;
        plan.load_compressed(encoded, memory, base, |out| {
            if interrupted && cursor >= encoded {
                return Err(Error::Read);
            }
            let end = cursor + out.len();
            out.copy_from_slice(data.get(cursor..end).ok_or(Error::Read)?);
            cursor = end;
            Ok(())
        })
    };
    assert_eq!(place(&mut memory[1..145], &payload, false), Ok(loaded));
    assert_eq!(memory[1..145], expected);
    assert_eq!(place(&mut memory[1..145], &payload, true), Err(Error::Read));
    payload[encoded] ^= 4;
    assert_eq!(
        place(&mut memory[1..145], &payload, false),
        Err(Error::Integrity)
    );
    assert_eq!(memory[0], 0xaa);
    assert_eq!(memory[145], 0xaa);
    assert_eq!(memory[1..145], [0; 144]);
}

#[test]
fn lz4_accepts_maximum_distance_and_short_input_windows() {
    use littledors_runtime::lz4;

    let literals = 65_535;
    let mut block = vec![0xff];
    block.extend([255; 256]);
    block.push(240);
    block.extend((0..literals).map(|index| index as u8));
    block.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 250, 0x50]);
    block.extend_from_slice(b"final");
    let mut output = vec![0; literals + 779 + 5];
    for window in [1, 2, 511, 512, 513] {
        let mut input = block.as_slice();
        lz4::decode(block.len(), &mut output, &mut vec![0; window], |out| {
            let (next, rest) = input.split_at(out.len());
            out.copy_from_slice(next);
            input = rest;
            Ok(())
        })
        .unwrap();
        assert_eq!(&output[literals..literals + 779], &output[..779]);
        assert_eq!(&output[output.len() - 5..], b"final");
    }

    block[258 + literals] = 0;
    block[259 + literals] = 0;
    let mut input = block.as_slice();
    assert_eq!(
        lz4::decode(block.len(), &mut output, &mut [0; 512], |out| {
            let (next, rest) = input.split_at(out.len());
            out.copy_from_slice(next);
            input = rest;
            Ok(())
        }),
        Err(Error::Bounds)
    );
}

#[test]
fn lz4_validates_overlap_termination_and_declared_ranges() {
    use littledors_runtime::lz4;

    let block = [0x1f, b'x', 1, 0, 0, 0x50, b'f', b'i', b'n', b'a', b'l'];
    let mut output = [0; 25];
    let decode = |bytes: &[u8], count: usize, output: &mut [u8]| {
        let mut cursor = 0;
        lz4::decode(count, output, &mut [0; 1], |out| {
            let end = cursor + out.len();
            out.copy_from_slice(bytes.get(cursor..end).ok_or(Error::Read)?);
            cursor = end;
            Ok(())
        })
    };
    assert_eq!(decode(&block, block.len(), &mut output), Ok(()));
    assert_eq!(&output[..20], &[b'x'; 20]);
    assert_eq!(&output[20..], b"final");
    for len in 0..block.len() {
        assert!(decode(&block[..len], len, &mut output).is_err());
    }
    assert!(decode(&block, block.len(), &mut output[..24]).is_err());
    assert!(decode(&block, usize::MAX, &mut output).is_err());
    assert_eq!(
        decode(&[0xf0, 255, 255, 255], 4, &mut output),
        Err(Error::Bounds)
    );
}

#[test]
fn arena_accounts_for_fragmentation_and_reclaims_only_quiet_generations() {
    use littledors_runtime::arena::{Arena, Free};

    let bytes = relocatable();
    let module = Module::parse(&bytes).unwrap();
    let mut large = bytes.clone();
    put(&mut large, 44, 288);
    reseal(&mut large);
    let large = Module::parse(&large).unwrap();
    let mut fixed = bytes.clone();
    // A fixed capsule cannot have relocation records.
    fixed.truncate(76);
    for (offset, value) in [(12, 0), (48, 0), (52, 0), (56, 76)] {
        put(&mut fixed, offset, value);
    }
    reseal(&mut fixed);
    let fixed = Module::parse(&fixed).unwrap();

    let base = 0x2003_c000;
    let mut arena = Arena::<4>::new(base, base + 4 * 144);
    assert_eq!(arena.reserve(&fixed), Err(Error::Address));
    let first = arena.reserve(&module).unwrap();
    let middle = arena.reserve(&module).unwrap();
    let last = arena.reserve(&module).unwrap();
    assert_eq!(
        arena.reclaim(middle, false, |_| panic!()),
        Err(Error::Occupied)
    );
    assert_eq!(arena.inventory_span(true, 0), None);
    assert_eq!(arena.inventory_span(false, 0), Some((432, 144)));
    assert_eq!(
        arena.free(),
        Free {
            total: 144,
            largest: 144
        }
    );
    arena
        .reclaim(middle, true, |extent| assert_eq!(extent, middle))
        .unwrap();
    assert_eq!(
        arena.free(),
        Free {
            total: 288,
            largest: 144
        }
    );
    assert_eq!(arena.reserve(&large), Err(Error::NoMemory));
    assert_eq!(arena.inventory_span(false, 0), Some((144, 144)));
    assert_eq!(arena.inventory_span(false, 1), Some((432, 144)));
    let reused = arena.reserve(&module).unwrap();
    assert_eq!(reused.base(), middle.base());
    assert_ne!(reused, middle);
    assert_eq!(
        arena.reclaim(middle, true, |_| panic!()),
        Err(Error::Address)
    );
    for allocation in [last, first, reused] {
        arena.reclaim(allocation, true, |_| {}).unwrap();
    }
    assert_eq!(
        arena.free(),
        Free {
            total: 576,
            largest: 576
        }
    );
    let isolated = arena.reserve(&large).unwrap();
    assert_eq!(isolated.base(), base);
    assert_eq!(arena.quarantine(first), Err(Error::Address));
    arena.quarantine(isolated).unwrap();
    assert_eq!(arena.inventory_span(true, 0), Some((0, 288)));
    assert_eq!(arena.inventory_span(true, 1), None);
    assert_eq!(
        arena.reclaim(isolated, true, |_| panic!()),
        Err(Error::Occupied)
    );
    assert_eq!(arena.accounting().quarantined, 288);
    assert_eq!(arena.accounting().allocated, 288);
    assert_eq!(arena.reserve(&large).unwrap().base(), base + 288);
    assert_eq!(arena.free().largest, 0);
}

#[test]
fn config_selects_memory_profile_once() {
    use littledors_runtime::boot::{BootConfig, MemoryProfile};

    for (config, expected) in [
        (b"SHELL=/shell.xap".as_slice(), MemoryProfile::Standard),
        (b"MEMORY=LEGACY\nSHELL=/shell.xap", MemoryProfile::Standard),
        (b"MEMORY=MINIMAL\nSHELL=/shell.xap", MemoryProfile::Minimal),
    ] {
        assert_eq!(BootConfig::parse(config).unwrap().memory_profile, expected);
    }
    assert!(BootConfig::parse(b"SHELL=/shell.xap\nMEMORY=UNKNOWN").is_err());
    assert!(BootConfig::parse(b"SHELL=/shell.xap\nMEMORY=MINIMAL\nMEMORY=STANDARD").is_err());
}

#[test]
fn rebase_thumb_pointer_in_two_slots_and_clear_bss_and_stack() {
    let bytes = relocatable();
    let module = Module::parse(&bytes).unwrap();
    let mut left = [0xaa; 156];
    let mut right = [0xaa; 156];
    let mut slot = Slot::new(0x2002_4000, 156);
    assert_eq!(slot.load(&module, &mut left).unwrap().entry, 0x2002_4001);
    assert_eq!(left[4..8], 0x2002_4001u32.to_le_bytes());
    assert_eq!(
        module.load(&mut right, 0x2002_8000).unwrap().entry,
        0x2002_8001
    );
    assert_eq!(right[4..8], 0x2002_8001u32.to_le_bytes());
    assert_eq!(left[8..16], [0; 8]);
    assert_eq!(left[16..48], [littledors_runtime::STACK_GUARD; 32]);
    assert_eq!(left[48..144], [0; 96]);
    assert_eq!(left[144..], [0xaa; 12]);
    assert_eq!(slot.load(&module, &mut left), Err(Error::Occupied));
    slot.clear(&mut left).unwrap();
    assert_eq!(&left[..144], &[0; 144]);
}

#[test]
fn repeated_app_reuse_preserves_four_resident_services_and_rejects_exhaustion() {
    use littledors_runtime::{APP_BASE, APP_BYTES, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS};

    let service_bytes = relocatable();
    let service = Module::parse(&service_bytes).unwrap();
    let mut residents = vec![[0u8; SERVICE_BYTES]; SERVICE_SLOTS];
    let mut slots: [_; SERVICE_SLOTS] = core::array::from_fn(|index| {
        Slot::new(SERVICE_BASE + (index * SERVICE_BYTES) as u32, SERVICE_BYTES)
    });
    for (slot, memory) in slots.iter_mut().zip(&mut residents) {
        slot.load(&service, memory).unwrap();
    }
    let snapshot = residents.clone();

    let mut app_bytes = service_bytes.clone();
    app_bytes[9] = 1;
    reseal(&mut app_bytes);
    let app = Module::parse(&app_bytes).unwrap();
    let mut app_slot = Slot::new(APP_BASE, APP_BYTES);
    let mut memory = vec![0; APP_BYTES];
    for _ in 0..10_000 {
        let image = app_slot.load(&app, &mut memory).unwrap();
        assert_eq!(image.entry, APP_BASE | 1);
        assert_eq!(app_slot.load(&app, &mut memory), Err(Error::Occupied));
        app_slot.clear(&mut memory).unwrap();
    }
    assert!(memory.iter().all(|byte| *byte == 0));
    assert!(
        slots
            .iter_mut()
            .zip(&mut residents)
            .all(|(slot, memory)| { slot.load(&service, memory) == Err(Error::Occupied) })
    );
    assert!(residents == snapshot);
}

#[test]
fn fails_closed_without_touching_destination() {
    let good = relocatable();
    for size in 0..good.len() {
        assert!(Module::parse(&good[..size]).is_err());
    }
    for (offset, value, error) in [
        (12, 3, Error::Format),
        (20, 1, Error::Entry),
        (24, u32::MAX, Error::Bounds),
        (48, 64, Error::Relocation),
        (68, 0x2002_0003, Error::Relocation),
        (76, 0, Error::Relocation),
    ] {
        let mut bytes = good.clone();
        put(&mut bytes, offset, value);
        reseal(&mut bytes);
        assert_eq!(Module::parse(&bytes).unwrap_err(), error);
    }
    for (offset, value, error) in [
        (8, 2, Error::Architecture),
        (11, 1, Error::Abi),
        (60, good[60] ^ 1, Error::Integrity),
    ] {
        let mut bytes = good.clone();
        bytes[offset] = value;
        assert_eq!(Module::parse(&bytes).unwrap_err(), error);
    }
    let mut short = [0xaa; 143];
    let module = Module::parse(&good).unwrap();
    assert_eq!(module.load(&mut short, 0x2002_4000), Err(Error::NoMemory));
    assert_eq!(module.load(&mut short, 0x2002_4001), Err(Error::Address));
    assert_eq!(short, [0xaa; 143]);
}

#[test]
fn startup_orders_dependencies_and_rolls_back_before_retry() {
    let a = Service {
        id: 1,
        version: 1,
        resources: 1,
        dependency: None,
        timer_period: 2,
    };
    let b = Service {
        id: 2,
        version: 2,
        resources: 2,
        dependency: Some((1, 1)),
        timer_period: 0,
    };
    let mut registry = Registry::<2>::new();
    let mut trace = vec![];
    assert_eq!(
        registry.start(&[b, a], 0, |id, op, _| {
            trace.push((id, op));
            if (id, op) == (2, START) { -6 } else { 0 }
        }),
        Err(ServiceError::Call(-6))
    );
    assert_eq!(
        trace,
        [
            (1, INIT),
            (1, START),
            (2, INIT),
            (2, START),
            (2, STOP),
            (2, DEINIT),
            (1, STOP),
            (1, DEINIT)
        ]
    );
    assert_eq!(registry.services().count(), 0);
    registry.start(&[b, a], 0, |_, _, _| 0).unwrap();
    assert_eq!(registry.discover(2, 3), None);
    assert_eq!(
        registry.call(2, 2, 42, |id, op, arg| {
            assert_eq!((id, op), (2, IPC));
            arg as i32
        }),
        Ok(42)
    );
    let mut events = vec![];
    for time in [1, 9, 9, 10] {
        registry
            .tick(time, |id, op, _| {
                events.push((id, op));
                0
            })
            .unwrap();
    }
    assert_eq!(events, [(1, EVENT), (1, EVENT)]);
}

#[test]
fn dependency_cycles_and_resource_conflicts_never_call_modules() {
    let a = Service {
        id: 1,
        version: 1,
        resources: 1,
        dependency: Some((2, 1)),
        timer_period: 0,
    };
    let mut b = Service {
        id: 2,
        version: 2,
        resources: 1,
        dependency: Some((1, 1)),
        timer_period: 0,
    };
    let mut registry = Registry::<2>::new();
    assert_eq!(
        registry.start(&[a, b], 0, |_, _, _| panic!()),
        Err(ServiceError::ResourceConflict)
    );
    b.resources = 2;
    assert_eq!(
        registry.start(&[a, b], 0, |_, _, _| panic!()),
        Err(ServiceError::Dependency)
    );
}

#[test]
fn reserves_fixed_slots_first_and_validates_buffer_regions() {
    use littledors_runtime::{FIXED_SERVICE_SLOTS, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS, service_slots};
    let second = SERVICE_BASE + SERVICE_BYTES as u32;
    assert_eq!(
        service_slots(&[None, Some(SERVICE_BASE), None, Some(second)]).unwrap()[..4],
        [2, 0, 3, 1]
    );
    assert_eq!(
        service_slots(&[Some(SERVICE_BASE + (FIXED_SERVICE_SLOTS * SERVICE_BYTES) as u32)]),
        Err(Error::Address)
    );
    let dynamic = service_slots(&[None; SERVICE_SLOTS]).unwrap();
    assert!(dynamic.iter().copied().eq(0..SERVICE_SLOTS));
    assert_eq!(
        service_slots(&[Some(second), Some(second)]),
        Err(Error::Occupied)
    );
    let bytes = relocatable();
    let module = Module::parse(&bytes).unwrap();
    let image = module.load(&mut [0; 144], second).unwrap();
    let base = second as usize;
    assert!(image.allows_buffer(base, 2, false));
    assert!(!image.allows_buffer(base, 2, true));
    assert!(image.allows_buffer(base + 4, 8, true));
    assert!(!image.allows_buffer(base + 15, 2, true));
    assert!(!image.allows_buffer(usize::MAX, 2, false));
    assert!(image.allows_buffer(base + 48, 96, true));
}

#[test]
fn optional_service_rejection_leaves_existing_services_running() {
    use littledors_runtime::services::{Error, Registry, Service};
    use littledors_sdk::{DEINIT, INIT, START, STOP};
    let existing = Service { id: 1, version: 1, resources: 0, dependency: None, timer_period: 0 };
    let external = Service { id: 2, ..existing };
    let mut registry = Registry::<4>::new();
    registry.start(&[existing], 0, |_, _, _| 0).unwrap();
    let mut calls = Vec::new();
    assert_eq!(registry.append(external, 0, |id, phase, _| {
        calls.push((id, phase));
        if phase == START { -3 } else { 0 }
    }), Err(Error::Call(-3)));
    assert_eq!(calls, [(2, INIT), (2, START), (2, STOP), (2, DEINIT)]);
    assert_eq!(registry.services().collect::<Vec<_>>(), [existing]);
    registry.append(external, 0, |_, _, _| 0).unwrap();
    let mut stopped = Vec::new();
    registry.stop(|id, phase, _| { stopped.push((id, phase)); 0 }).unwrap();
    assert_eq!(stopped, [(2, STOP), (2, DEINIT), (1, STOP), (1, DEINIT)]);
}

#[cfg(any(feature = "general-xsv-8", feature = "general-xsv-16"))]
#[test]
fn expanded_registrations_require_general_configuration() {
    use littledors_runtime::boot::{BootConfig, ConfigError};
    let mut config = String::from("SHELL=/sys/shell.xap\n");
    for slot in 0..littledors_runtime::SERVICE_SLOTS {
        config.push_str(&format!("SERVICE=/sys/{slot}.xsv\n"));
    }
    assert!(matches!(BootConfig::parse(config.as_bytes()), Err(ConfigError::TooManyServices)));
    config.push_str("MEMORY=GENERAL\n");
    assert_eq!(
        BootConfig::parse(config.as_bytes()).unwrap().services.iter().flatten().count(),
        littledors_runtime::SERVICE_SLOTS
    );
}

#[test]
fn rejects_truncated_thumb32_entry_and_fixup_targets() {
    let mut bytes = relocatable();
    bytes[HEADER..HEADER + 2].copy_from_slice(&[0, 0xf0]);
    reseal(&mut bytes);
    assert_eq!(Module::parse(&bytes).unwrap_err(), Error::Entry);
}

#[test]
fn fuzzes_seeded_little_endian_capsules_with_and_without_valid_crc() {
    let seed = relocatable();
    let mut state = 0x9e37_79b9u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let mut accepted = 0;
    for trial in 0..20_000 {
        let mut bytes = seed.clone();
        for _ in 0..1 + next() % 6 {
            let index = next() as usize % bytes.len();
            bytes[index] ^= next() as u8;
        }
        if trial % 3 == 0 {
            bytes.truncate(next() as usize % 81);
        }
        if trial % 2 == 0 && bytes.len() >= HEADER {
            reseal(&mut bytes);
        }
        if let Ok(module) = Module::parse(&bytes) {
            accepted += 1;
            let mut memory = [0x6d; 256];
            let original = memory;
            let base = if trial % 7 == 0 {
                0xffff_fff8
            } else {
                0x2002_8000
            };
            match module.load(&mut memory, base) {
                Ok(image) => {
                    assert_eq!(image.entry & 1, 1);
                    assert_eq!(image.stack_top & 7, 0);
                    assert!((base..image.stack_bottom).contains(&(image.entry & !1)));
                    assert_eq!(&memory[module.ram..], &original[module.ram..]);
                    assert!(
                        memory[(image.stack_bottom - base) as usize
                            ..(image.stack_bottom - base) as usize + 32]
                            .iter()
                            .all(|&byte| byte == littledors_runtime::STACK_GUARD)
                    );
                }
                Err(_) => assert_eq!(memory, original),
            }
        }
    }
    assert!(accepted > 100, "structured mutation must reach the loader");
}

#[test]
fn failed_init_is_deinitialized_and_unpublished() {
    let service = Service {
        id: 1,
        version: 1,
        resources: 1,
        dependency: None,
        timer_period: 0,
    };
    let mut registry = Registry::<1>::new();
    let mut trace = Vec::new();
    assert_eq!(
        registry.start(&[service], 0, |_, op, _| {
            trace.push(op);
            if op == INIT { -6 } else { 0 }
        }),
        Err(ServiceError::Call(-6))
    );
    assert_eq!(trace, [INIT, DEINIT]);
    assert_eq!(registry.discover(1, 1), None);
}

#[test]
fn streaming_matches_buffered_load_and_scrubs_failed_transactions() {
    use littledors_runtime::{LoadPlan, STREAM_CHUNK_BYTES};

    let data_start = 4;
    let data_words = 4300;
    let table = HEADER + data_start + 4 * data_words;
    let mut bytes = vec![0; table + 4 * data_words];
    bytes[..HEADER].copy_from_slice(&relocatable()[..HEADER]);
    bytes[HEADER..HEADER + 2].copy_from_slice(&[0x70, 0x47]);
    let file_bytes = bytes.len() as u32;
    for (at, value) in [
        (32, 4 * data_words as u32),
        (44, 32 * 1024),
        (48, table as u32),
        (52, 4 * data_words as u32),
        (56, file_bytes),
    ] {
        put(&mut bytes, at, value);
    }
    for index in 0..data_words {
        let offset = data_start + 4 * index;
        put(&mut bytes, HEADER + offset, 0x2002_0001);
        put(&mut bytes, table + 4 * index, offset as u32);
    }
    reseal(&mut bytes);
    let base = 0x2003_c000;
    let mut expected = vec![0xff; 32 * 1024];
    let loaded = Module::parse(&bytes).unwrap().load(&mut expected, base);
    assert!(loaded.is_ok());

    let run = |input: &[u8], fail_at: Option<usize>, destination: &mut [u8]| {
        let header = input[..HEADER].try_into().unwrap();
        let plan = LoadPlan::inspect(header, input.len())?;
        let mut cursor = HEADER;
        plan.load_stream(header, destination, base, |out| {
            assert!(out.len() <= STREAM_CHUNK_BYTES);
            let end = cursor + out.len();
            if fail_at.is_some_and(|at| at <= end) {
                return Err(Error::Read);
            }
            if out.is_empty() && cursor != input.len() {
                return Err(Error::Read);
            }
            out.copy_from_slice(&input[cursor..end]);
            cursor = end;
            Ok(())
        })
    };

    let mut actual = vec![0xaa; expected.len() + 2];
    assert_eq!(run(&bytes, None, &mut actual[1..]), loaded);
    assert_eq!(&actual[1..actual.len() - 1], expected);
    let mut corrupt_image = bytes.clone();
    corrupt_image[HEADER + 12] ^= 2;
    let mut corrupt_table = bytes.clone();
    put(&mut corrupt_table, table + 4 * (data_words - 1), 4);
    reseal(&mut corrupt_table);
    for (input, failure, error) in [
        (&bytes, Some(HEADER + 513), Error::Read),
        (&bytes, Some(table + 513), Error::Read),
        (&corrupt_image, None, Error::Relocation),
        (&corrupt_table, None, Error::Relocation),
    ] {
        actual.fill(0xaa);
        assert_eq!(run(input, failure, &mut actual[1..]), Err(error));
        assert_eq!(actual.first(), Some(&0xaa));
        assert_eq!(actual.last(), Some(&0xaa));
        assert!(actual[1..actual.len() - 1].iter().all(|&byte| byte == 0));
    }

    let header = bytes[..HEADER].try_into().unwrap();
    let plan = LoadPlan::inspect(header, bytes.len()).unwrap();
    let mut cursor = HEADER;
    assert_eq!(
        plan.load_stream(header, &mut actual[1..], base, |out| {
            if out.is_empty() {
                return Err(Error::Read);
            }
            out.copy_from_slice(&bytes[cursor..cursor + out.len()]);
            cursor += out.len();
            Ok(())
        }),
        Err(Error::Read),
    );
    assert!(actual[1..actual.len() - 1].iter().all(|&byte| byte == 0));

    let mut bad_crc = bytes;
    // A valid Thumb halfword with different contents reaches the CRC check.
    bad_crc[HEADER] ^= 1;
    assert_eq!(run(&bad_crc, None, &mut actual[1..]), Err(Error::Integrity));
}

#[test]
fn streaming_loader_rejects_a_replaced_vfs_source_and_allows_retry() {
    use std::cell::Cell;

    use littledors_runtime::LoadPlan;
    use littledors_storage::{
        DirEntry, Error as FsError, MountPoint, RamVolume, ReadOnlyVolume, Vfs, VfsError,
        WritableVolume,
    };

    struct Removable<'a> {
        files: RamVolume<'a>,
        available: Cell<bool>,
        fail_at: Cell<Option<usize>>,
    }

    impl ReadOnlyVolume for Removable<'_> {
        fn media_valid(&self) -> bool {
            self.available.get()
        }

        fn stat(&self, path: &str) -> Result<DirEntry, FsError> {
            ReadOnlyVolume::stat(&self.files, path)
        }

        fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), FsError> {
            ReadOnlyVolume::read_dir(&self.files, path, visit)
        }

        fn read_at(&self, path: &str, offset: usize, out: &mut [u8]) -> Result<usize, FsError> {
            let result = ReadOnlyVolume::read_at(&self.files, path, offset, out);
            if self.fail_at.get() == Some(offset) {
                self.available.set(false);
            }
            result
        }
    }

    let image = WritableVolume::format().unwrap().finish().unwrap();
    let bytes = relocatable();
    let files = [("timer.xsv", bytes.as_slice())];
    let volume = Removable {
        files: RamVolume::new(&files).unwrap(),
        available: Cell::new(true),
        fail_at: Cell::new(Some(HEADER)),
    };
    let mut vfs = Vfs::new();
    vfs.mount_image(&image).unwrap();
    vfs.mount_owned_volume(3, MountPoint::Sd, &volume).unwrap();

    let prepare = |vfs: &mut Vfs<'_>| {
        let id = vfs.open("/sd/timer.xsv").unwrap();
        let mut header = [0; HEADER];
        assert_eq!(vfs.read(id, &mut header), Ok(HEADER));
        let plan = LoadPlan::inspect(&header, vfs.file_size(id).unwrap()).unwrap();
        (id, header, plan)
    };
    let (stale, header, plan) = prepare(&mut vfs);
    let generation = vfs.file_mount_generation(stale).unwrap();
    let mut target = [0xaa; 146];
    let mut place = |vfs: &mut Vfs<'_>, id, header: &[u8; HEADER], plan: &LoadPlan| {
        plan.load_stream(header, &mut target[1..], 0x2002_4000, |out| {
            if out.is_empty() {
                if vfs.read(id, &mut [0]).map_err(|_| Error::Read)? != 0 {
                    return Err(Error::Bounds);
                }
                vfs.close(id).map_err(|_| Error::Read)
            } else if vfs.read(id, out).map_err(|_| Error::Read)? == out.len() {
                Ok(())
            } else {
                Err(Error::Read)
            }
        })
    };
    assert_eq!(place(&mut vfs, stale, &header, &plan), Err(Error::Read));
    volume.available.set(true);
    volume.fail_at.set(None);
    vfs.mount_owned_volume(4, MountPoint::Sd, &volume).unwrap();
    assert_eq!(vfs.close(stale), Err(VfsError::InvalidHandle));
    let (id, header, plan) = prepare(&mut vfs);
    assert_ne!(vfs.file_mount_generation(id), Ok(generation));
    assert!(place(&mut vfs, id, &header, &plan).is_ok());
    assert_eq!(target[0], 0xaa);
    assert_eq!(target[145], 0xaa);
}

#[test]
fn cancelled_large_load_can_reacquire_without_touching_neighbor() {
    use littledors_runtime::{LoadPlan, STREAM_CHUNK_BYTES, arena::Arena};

    let layout = relocatable();
    let adjacent = Module::parse(&layout).unwrap();
    let mut bytes = vec![0x5a; HEADER + 32 * 1024];
    bytes[..HEADER].copy_from_slice(&layout[..HEADER]);
    bytes[HEADER..HEADER + 4].copy_from_slice(&[0x70, 0x47, 0, 0]);
    let ram = 40 * 1024;
    let length = bytes.len() as u32;
    for (offset, value) in [
        (32, 32 * 1024 - 4),
        (44, ram as u32),
        (48, 0),
        (52, 0),
        (56, length),
    ] {
        put(&mut bytes, offset, value);
    }
    reseal(&mut bytes);
    let header = bytes[..HEADER].try_into().unwrap();
    let plan = LoadPlan::inspect(header, bytes.len()).unwrap();
    let base = 0x2003_c000;
    let mut arena = Arena::<2>::new(base, base + (adjacent.ram + ram) as u32);
    let active = arena.reserve(&adjacent).unwrap();
    let candidate = arena.reserve(&plan).unwrap();
    let mut backing = vec![0xa5; adjacent.ram + ram];
    let (resident, private) = backing.split_at_mut(adjacent.ram);

    let mut cursor = HEADER;
    let result = plan.load_stream(header, private, candidate.base(), |out| {
        if cursor >= HEADER + STREAM_CHUNK_BYTES {
            return Err(Error::Read);
        }
        out.copy_from_slice(&bytes[cursor..cursor + out.len()]);
        cursor += out.len();
        Ok(())
    });
    assert_eq!(result, Err(Error::Read));
    assert!(private.iter().all(|&byte| byte == 0));
    assert!(resident.iter().all(|&byte| byte == 0xa5));
    arena.reclaim(candidate, true, |_| {}).unwrap();

    let retry = arena.reserve(&plan).unwrap();
    assert_eq!(retry.base(), candidate.base());
    assert_ne!(retry, candidate);
    assert_eq!(
        arena.reclaim(candidate, true, |_| panic!()),
        Err(Error::Address)
    );
    let mut cursor = HEADER;
    assert!(
        plan.load_stream(header, private, retry.base(), |out| {
            out.copy_from_slice(&bytes[cursor..cursor + out.len()]);
            cursor += out.len();
            Ok(())
        })
        .is_ok()
    );
    assert_eq!(cursor, bytes.len());
    assert!(resident.iter().all(|&byte| byte == 0xa5));
    assert_eq!(active.base(), base);
}
