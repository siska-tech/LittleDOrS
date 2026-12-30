use littledors_runtime::resources::{Capability, CompositeDriver, Id, Leases};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, resource::*};

const MEMBERS: [Id; 11] = [
    Id(GPIO, 2),
    Id(GPIO, 3),
    Id(GPIO, 4),
    Id(GPIO, 5),
    Id(GPIO, 6),
    Id(GPIO, 7),
    Id(PIO_INSTRUCTIONS, 0),
    Id(PIO_SM, 0),
    Id(DMA, 0),
    Id(IRQ, 1),
    Id(LOGICAL_BUS, 0),
];

#[derive(Default)]
struct Driver {
    fail_prepare: Option<Id>,
    not_quiet: Option<Id>,
    calls: Vec<(char, u32, Id)>,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, token: u32, id: Id) -> Result<(), i32> {
        self.calls.push(('p', token, id));
        if self.fail_prepare == Some(id) {
            Err(NO_RESOURCE)
        } else {
            Ok(())
        }
    }

    fn quiesce(&mut self, token: u32, id: Id) -> bool {
        self.calls.push(('q', token, id));
        self.not_quiet != Some(id)
    }

    fn release(&mut self, token: u32, id: Id) {
        self.calls.push(('r', token, id));
    }
}

fn catalog() -> [Capability; MEMBERS.len()] {
    MEMBERS.map(|id| Capability {
        id,
        modes: EXCLUSIVE,
        owners: &[],
    })
}

fn trace(driver: &Driver) -> Vec<(char, Id)> {
    driver.calls.iter().map(|&(op, _, id)| (op, id)).collect()
}

#[test]
fn every_failed_prepare_unwinds_the_touched_prefix_in_reverse() {
    let mut leases = Leases::<24>::new();
    let catalog = catalog();
    for (index, &member) in MEMBERS.iter().enumerate() {
        let mut driver = Driver {
            fail_prepare: Some(member),
            ..Driver::default()
        };
        assert_eq!(
            leases.acquire_composite(&catalog, 1, &MEMBERS, &mut driver),
            Err(NO_RESOURCE)
        );
        let prefix = &MEMBERS[..=index];
        let expected: Vec<_> = prefix
            .iter()
            .map(|&id| ('p', id))
            .chain(prefix.iter().rev().map(|&id| ('q', id)))
            .chain(prefix.iter().rev().map(|&id| ('r', id)))
            .collect();
        assert_eq!(trace(&driver), expected);

        let previously_issued = driver.calls[0].1;
        let token = leases
            .acquire_composite(&catalog, 1, &MEMBERS, &mut Driver::default())
            .unwrap();
        assert_ne!(token, previously_issued);
        assert_eq!(
            leases.stop_composite(1, previously_issued, &mut driver),
            INVALID
        );
        assert_eq!(leases.stop_composite(1, token, &mut Driver::default()), 0);
    }
}

#[test]
fn conflicts_with_legacy_claims_and_enforces_policy_capacity_and_generation() {
    let catalog = catalog();
    let mut driver = Driver::default();
    let mut leases = Leases::<24>::new();
    let mut legacy = [0; 4];
    // Existing HID owns the PIO bank wholesale and uses two GPU pin numbers.
    let usb = [Id(USB, 1), Id(PIO, 0), Id(GPIO, 6), Id(GPIO, 7), Id(IRQ, 0)];
    assert_eq!(leases.acquire_binding(4, &usb, &mut legacy), 0);
    assert_eq!(
        leases.acquire_composite(&catalog, 1, &MEMBERS, &mut driver),
        Err(BUSY)
    );
    assert!(driver.calls.is_empty());
    assert_eq!(leases.release_binding(4, u32::from_le_bytes(legacy)), 0);

    let mut uart = [0; 4];
    let mut sd = [0; 4];
    assert_eq!(
        leases.acquire_binding(5, &[Id(UART, 0), Id(GPIO, 0), Id(GPIO, 1)], &mut uart),
        0
    );
    let spi = [
        Id(SPI, 0),
        Id(GPIO, 16),
        Id(GPIO, 17),
        Id(GPIO, 18),
        Id(GPIO, 19),
        Id(GPIO, 20),
    ];
    assert_eq!(leases.acquire_binding(6, &spi, &mut sd), 0);

    for _ in 0..4 {
        let token = leases
            .acquire_composite(&catalog, 1, &MEMBERS, &mut driver)
            .unwrap();
        assert_eq!(
            leases.composite_claims(1, token).collect::<Vec<_>>(),
            MEMBERS
        );
        assert_eq!(
            leases.acquire_composite(&catalog, 1, &MEMBERS[..1], &mut driver),
            Err(BUSY)
        );
        assert_eq!(leases.stop_composite(2, token, &mut driver), INVALID);
        assert_eq!(leases.release_binding(1, token), INVALID);
        assert_eq!(leases.acquire_binding(4, &[Id(PIO, 0)], &mut legacy), BUSY);
        assert_eq!(leases.stop_composite(1, token, &mut driver), 0);
        assert_eq!(leases.stop_composite(1, token, &mut driver), INVALID);
        assert_eq!(
            leases.binding_claims(5, u32::from_le_bytes(uart)).count(),
            3
        );
        assert_eq!(leases.binding_claims(6, u32::from_le_bytes(sd)).count(), 6);
    }
    assert_eq!(
        leases.acquire_composite(&catalog, 1, &[MEMBERS[0]; 2], &mut driver),
        Err(INVALID)
    );
    assert_eq!(
        leases.acquire_composite(&catalog[..10], 1, &MEMBERS, &mut driver),
        Err(NO_RESOURCE)
    );
    assert_eq!(
        Leases::<10>::new().acquire_composite(&catalog, 1, &MEMBERS, &mut driver),
        Err(INVALID)
    );
}

#[test]
fn incomplete_teardown_blocks_all_members_and_masks_late_completions() {
    for (fail_prepare, not_quiet) in [(None, Id(DMA, 0)), (Some(Id(IRQ, 1)), Id(IRQ, 1))] {
        let mut driver = Driver {
            fail_prepare,
            not_quiet: Some(not_quiet),
            ..Driver::default()
        };
        let mut leases = Leases::<24>::new();
        let created = leases.acquire_composite(&catalog(), 11, &MEMBERS, &mut driver);
        let generation = driver.calls[0].1;
        if fail_prepare.is_some() {
            assert_eq!(created, Err(BUSY));
        } else {
            assert_eq!(created, Ok(generation));
            assert_eq!(leases.stop_composite(11, generation, &mut driver), BUSY);
        }
        assert!(driver.calls.iter().all(|(op, _, _)| *op != 'r'));
        assert_eq!(driver.calls.last(), Some(&('q', generation, not_quiet)));
        assert!(!leases.holds(11, not_quiet));
        assert_eq!(leases.composite_claims(11, generation).count(), 0);
        leases.retire(11);
        leases.retire_bindings(11);
        assert_eq!(leases.stop_composite(11, generation, &mut driver), INVALID);
        for id in MEMBERS {
            assert_eq!(leases.acquire_binding(12, &[id], &mut [0; 4]), BUSY);
        }
        assert_eq!(leases.acquire_binding(12, &[Id(DMA, 7)], &mut [0; 4]), 0);
    }
}

#[test]
fn owner_retired_without_a_driver_quarantines_instead_of_publishing_a_stale_lease() {
    let mut leases = Leases::<24>::new();
    let mut driver = Driver::default();
    let token = leases
        .acquire_composite(&catalog(), 1, &MEMBERS, &mut driver)
        .unwrap();
    assert!(!leases.retire(1));
    assert!(!leases.retire_bindings(1));
    assert_eq!(leases.composite_claims(1, token).count(), 0);
    assert_eq!(leases.acquire_binding(2, &[MEMBERS[0]], &mut [0; 4]), BUSY);
    assert_eq!(leases.stop_composite(1, token, &mut driver), INVALID);
}
