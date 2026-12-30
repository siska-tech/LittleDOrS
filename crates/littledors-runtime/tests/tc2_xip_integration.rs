//! Phase 11 TC2/TB2 integration tests for RP2040/RP2350 XIP/Hybrid capsules,
//! Flash Arbiter Core-0 quiescence, Proposal P1 composite gSPI leases,
//! LittleFS coexistence, and Power constraint admission.

use littledors_runtime::{
    APP_BASE, Error, Kind, SERVICE_BASE, SERVICE_BYTES, STACK_GUARD, STACK_GUARD_BYTES,
    arena::Arena,
    checksum,
    flash_arbiter::{
        Arbiter, Board, Client, Clock, Core1Gate, Part, Policy, QuiesceHook, QuiesceRefusal,
        Refusal, RegisterError, Timing, WindowKind,
    },
    resources::{Capability, CompositeDriver, Id, Leases},
    xip,
};
use littledors_sdk::{
    BUSY, INVALID, IO,
    resource::{DMA, EXCLUSIVE, GPIO, IRQ, PIO, PIO_INSTRUCTIONS, PIO_SM},
};

fn word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn make_service_capsule(
    window: xip::Window,
    slot_base: u32,
    version: u8,
    hybrid: bool,
    ram_bytes: u32,
) -> (usize, u32, Vec<u8>) {
    let (index, flash_addr, _) = xip::slot_in(window, slot_base, Kind::Service).unwrap();
    let hot_bytes = if hybrid { 8u32 } else { 0u32 };
    let data_bytes = 4u32;
    let stored = 64 + 4 + 4 + hot_bytes as usize + data_bytes as usize;
    let mut bytes = vec![0xff; xip::SECTOR_BYTES as usize];
    bytes[..stored].fill(0);
    let magic = if hybrid { b"LDH1" } else { b"LDX1" };
    bytes[..4].copy_from_slice(magic);
    bytes[4..12].copy_from_slice(&[version, 0, 64, 0, 1, Kind::Service as u8, 1, 0]);
    for (offset, value) in [
        (16, flash_addr),
        (20, flash_addr + 65), // Thumb entry inside .text
        (24, 4),               // .text
        (28, 4),               // .rodata
        (32, data_bytes),      // .data
        (36, 4),               // .bss
        (40, 64),              // stack (includes 32 B STACK_GUARD)
        (44, ram_bytes),       // total RAM reservation
        (48, slot_base),       // RAM slot selector
        (52, hot_bytes),       // .hot
        (56, stored as u32),   // stored package length
    ] {
        word(&mut bytes, offset, value);
    }
    bytes[64..66].copy_from_slice(&[0x70, 0x47]); // bx lr
    bytes[68..72].copy_from_slice(b"RO\0\0");
    if hybrid {
        bytes[72..74].copy_from_slice(&[0x70, 0x47]); // hot bx lr
        word(&mut bytes, 80, flash_addr + 68);
    } else {
        word(&mut bytes, 72, flash_addr + 68);
    }
    let crc = checksum(&bytes[..stored]);
    word(&mut bytes, 60, crc);
    (index, flash_addr, bytes)
}

#[test]
fn rp2040_4mib_and_2mib_experimental_xip_and_hybrid_capsules_enforce_abi_and_ram_caps() {
    // 1. 4 MiB RP2040 window (0x1020_0000+, compatible with existing 448-block LittleFS).
    for hybrid in [false, true] {
        let (index, flash_addr, bytes) =
            make_service_capsule(xip::Window::RP2040_4MIB, SERVICE_BASE, 1, hybrid, 8_960);
        assert_eq!(index, 2);
        assert_eq!(flash_addr, 0x1020_0000 + 2 * 256 * 1024);
        let plan =
            xip::Plan::inspect_in(xip::Window::RP2040_4MIB, &bytes, flash_addr, Kind::Service)
                .unwrap();
        assert!(!plan.dynamic());
        let mut ram = vec![0xcc; SERVICE_BYTES];
        let image = plan.load(&mut ram, SERVICE_BASE).unwrap();
        // Code + RO stay in Flash (read-only), mutable state + guard in SRAM.
        assert!(image.allows_buffer(flash_addr as usize + 68, 4, false));
        assert!(!image.allows_buffer(flash_addr as usize + 68, 4, true));
        if hybrid {
            assert!(image.allows_buffer(SERVICE_BASE as usize, 8, false));
            assert!(!image.allows_buffer(SERVICE_BASE as usize, 8, true));
            assert!(image.allows_buffer(SERVICE_BASE as usize + 8, 4, true));
        } else {
            assert!(image.allows_buffer(SERVICE_BASE as usize, 4, true));
        }
        let guard_start = 8_960 - 64;
        assert_eq!(&ram[guard_start..guard_start + STACK_GUARD_BYTES], &[STACK_GUARD; 32]);
    }

    // 2. Dynamic XIP v2 (r9) on RP2040 is capped to 16 KiB Arena (vs 360 KiB on RP2350).
    let (_, addr_ok, bytes_ok) =
        make_service_capsule(xip::Window::RP2040_4MIB, SERVICE_BASE, 2, false, 16 * 1024);
    let plan =
        xip::Plan::inspect_in(xip::Window::RP2040_4MIB, &bytes_ok, addr_ok, Kind::Service).unwrap();
    assert!(plan.dynamic());
    let mut arena = Arena::<1>::new(0x2003_c000, 0x2004_0000);
    let alloc = arena.reserve_layout(true, plan.ram_bytes()).unwrap();
    let mut sram = vec![0u8; alloc.bytes()];
    let loaded = plan.load(&mut sram, alloc.base()).unwrap();
    assert_eq!(loaded.base, 0x2003_c000);

    // Exceeding RP2040 16 KiB dynamic Arena cap is rejected with NoMemory.
    let (_, addr_too_big, bytes_too_big) = make_service_capsule(
        xip::Window::RP2040_4MIB,
        SERVICE_BASE,
        2,
        false,
        16 * 1024 + 8,
    );
    assert_eq!(
        xip::Plan::inspect_in(
            xip::Window::RP2040_4MIB,
            &bytes_too_big,
            addr_too_big,
            Kind::Service
        )
        .unwrap_err(),
        Error::NoMemory
    );

    // 3. Experimental 2 MiB Pico W study window (0x1018_0000+, 64 KiB slots).
    // Strictly opt-in; never active on default product Flash layout.
    let (idx2, addr2, bytes2) = make_service_capsule(
        xip::Window::RP2040_2MIB_EXPERIMENTAL,
        SERVICE_BASE + SERVICE_BYTES as u32,
        1,
        true,
        9_216,
    );
    assert_eq!(idx2, 3);
    assert_eq!(addr2, 0x1018_0000 + 3 * 64 * 1024);
    let plan2 = xip::Plan::inspect_in(
        xip::Window::RP2040_2MIB_EXPERIMENTAL,
        &bytes2,
        addr2,
        Kind::Service,
    )
    .unwrap();
    let mut slot1 = vec![0u8; SERVICE_BYTES];
    let loaded2 = plan2
        .load(&mut slot1, SERVICE_BASE + SERVICE_BYTES as u32)
        .unwrap();
    assert_eq!(loaded2.base, SERVICE_BASE + SERVICE_BYTES as u32);
    // The 2 MiB experimental descriptor is rejected under the standard 4 MiB window.
    assert_eq!(
        xip::Plan::inspect(&bytes2, addr2, 4 * 1024 * 1024, Kind::Service).unwrap_err(),
        Error::Address
    );
    // App slot 0 stays intact under 2 MiB experimental window as well.
    let (app_idx, app_addr, _) =
        xip::slot_in(xip::Window::RP2040_2MIB_EXPERIMENTAL, APP_BASE, Kind::App).unwrap();
    assert_eq!((app_idx, app_addr), (0, 0x1018_0000));
}

struct StubClock(u32);
impl Clock for StubClock {
    fn now_us(&mut self) -> u32 {
        self.0
    }
}

struct XipServiceHook {
    allow_quiesce: bool,
    quiesced: bool,
    quiesce_calls: u32,
    resume_calls: u32,
    quarantined: bool,
}

impl QuiesceHook for XipServiceHook {
    fn quiesce(&mut self, _kind: WindowKind) -> bool {
        self.quiesce_calls += 1;
        if self.allow_quiesce {
            self.quiesced = true;
            true
        } else {
            self.quarantined = true;
            false
        }
    }

    fn resume(&mut self) {
        self.resume_calls += 1;
        self.quiesced = false;
    }
}

#[test]
fn flash_arbiter_quiesces_xip_service_for_program_and_erase_and_fails_closed() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<2, false>::new(
        Board {
            core1_pause_in_sram: false,
            core1_deadline_us: 100_000,
        },
        &gate,
    );
    // Identify W25Q16JV (2 MiB) for RP2040; LittleFS occupies 0x4_0000..0x18_0000 (320 blocks)
    // when studying 2 MiB XIP coexistence at 0x18_0000..0x20_0000.
    arbiter
        .identify(
            0x00ef_4015,
            &[Part {
                jedec: 0x00ef_4015,
                bytes: 2 * 1024 * 1024,
                timing: Timing {
                    program_us: 3_000,
                    erase_us: 400_000,
                },
            }],
        )
        .unwrap();
    let littlefs = arbiter
        .register(Client {
            name: "LITTLEFS",
            start: 0x04_0000,
            end: 0x18_0000,
        })
        .unwrap();
    // Overlapping client registration into LittleFS must be rejected.
    assert_eq!(
        arbiter.register(Client {
            name: "BAD-XIP",
            start: 0x17_f000,
            end: 0x1c_0000,
        }),
        Err(RegisterError::Overlap)
    );
    // Disjoint XIP / firmware update region registers cleanly.
    let _xip_region = arbiter
        .register(Client {
            name: "XIP-EXP",
            start: 0x18_0000,
            end: 0x20_0000,
        })
        .unwrap();

    let mut clock = StubClock(1000);
    let mut hook = XipServiceHook {
        allow_quiesce: true,
        quiesced: false,
        quiesce_calls: 0,
        resume_calls: 0,
        quarantined: false,
    };

    // 1. ReadOnly policy refuses Flash window, and hook is resumed cleanly.
    assert_eq!(
        arbiter.run_quiesced(
            littlefs,
            WindowKind::Program,
            0x04_0000,
            256,
            &mut clock,
            &mut hook,
            || Ok::<(), ()>(()),
        ),
        Err(QuiesceRefusal::Arbiter(Refusal::ReadOnly))
    );
    assert_eq!((hook.quiesce_calls, hook.resume_calls, hook.quiesced), (1, 1, false));

    // 2. Maintenance policy grants Program (3 ms) and Erase (400 ms) with quiesce -> op -> resume.
    arbiter.set_policy(Policy::Maintenance);
    let mut flash_ops = 0u32;
    for (kind, len) in [(WindowKind::Program, 256), (WindowKind::Erase, 4096)] {
        let res = arbiter.run_quiesced(
            littlefs,
            kind,
            0x04_0000,
            len,
            &mut clock,
            &mut hook,
            || {
                flash_ops += 1;
                Ok::<(), ()>(())
            },
        );
        assert_eq!(res, Ok(Ok(())));
    }
    assert_eq!(flash_ops, 2);
    assert_eq!((hook.quiesce_calls, hook.resume_calls, hook.quiesced), (3, 3, false));

    // 3. Failed quiesce (hung DMA) fails closed: Flash op never runs, resume is NOT called,
    // and XIP extent lease is transitioned to HELD (1 << 31).
    let mut xip_leases = xip::Leases::new();
    let xip_gen = xip_leases.acquire_mapped(2, 16 * 1024).unwrap();
    hook.allow_quiesce = false;
    let refused = arbiter.run_quiesced(
        littlefs,
        WindowKind::Erase,
        0x04_0000,
        4096,
        &mut clock,
        &mut hook,
        || {
            flash_ops += 1;
            Ok::<(), ()>(())
        },
    );
    assert_eq!(refused, Err(QuiesceRefusal::ServiceNotQuiet));
    assert_eq!(flash_ops, 2); // Flash untouched
    assert!(hook.quarantined);
    assert_eq!(hook.resume_calls, 3); // Not resumed
    xip_leases.hold(2, xip_gen).unwrap();
    assert_eq!(xip_leases.inventory(), (0, 1, 1));
    assert_eq!(xip_leases.release(2, xip_gen), Err(Error::Occupied));
    assert_eq!(xip_leases.acquire(2), Err(Error::Occupied));
}

#[test]
fn proposal_p1_composite_gspi_lease_enforces_pio_dma_irq_gpio_ownership_and_quarantine() {
    const GSPI_IDS: [Id; 8] = [
        Id(GPIO, 23),            // WL_ON
        Id(GPIO, 24),            // DIO / WL_HOST_WAKE
        Id(GPIO, 25),            // CS
        Id(GPIO, 29),            // CLK
        Id(PIO_INSTRUCTIONS, 0), // PIO0 instruction memory
        Id(PIO_SM, 0),           // PIO0 SM0
        Id(DMA, 0),              // 1 DMA channel
        Id(IRQ, 7),              // PIO0_IRQ_0
    ];
    const WIFI_OWNER: u32 = 0x5749_4649;
    const USB_OWNER: u32 = 0x5553_4231;

    let mut catalog = [Capability {
        id: Id(0, 0),
        modes: EXCLUSIVE,
        owners: &[],
    }; 9];
    for (i, id) in GSPI_IDS.iter().copied().enumerate() {
        catalog[i] = Capability {
            id,
            modes: EXCLUSIVE,
            owners: &[WIFI_OWNER],
        };
    }
    // Whole PIO0 (e.g., pio-usb-host) conflicts with PIO0 SM0 / instructions.
    catalog[8] = Capability {
        id: Id(PIO, 0),
        modes: EXCLUSIVE,
        owners: &[USB_OWNER],
    };

    struct GspiDriver {
        fail_prepare_on: Option<Id>,
        fail_quiesce_on: Option<Id>,
        log: Vec<(&'static str, Id)>,
    }
    impl CompositeDriver for GspiDriver {
        fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
            self.log.push(("prepare", id));
            if self.fail_prepare_on == Some(id) {
                Err(IO)
            } else {
                Ok(())
            }
        }
        fn quiesce(&mut self, _: u32, id: Id) -> bool {
            self.log.push(("quiesce", id));
            self.fail_quiesce_on != Some(id)
        }
        fn release(&mut self, _: u32, id: Id) {
            self.log.push(("release", id));
        }
    }

    let mut leases = Leases::<16>::new();
    let mut drv = GspiDriver {
        fail_prepare_on: Some(Id(DMA, 0)),
        fail_quiesce_on: None,
        log: Vec::new(),
    };
    // 1. Partial INIT failure unwinds touched resources in reverse dependency order.
    assert_eq!(
        leases.acquire_composite(&catalog, WIFI_OWNER, &GSPI_IDS, &mut drv),
        Err(IO)
    );
    assert_eq!(
        drv.log.iter().filter(|(op, _)| *op == "release").count(),
        7
    );

    // 2. Clean acquire blocks conflicting PIO(0) owner, then clean STOP retires in reverse order.
    drv.fail_prepare_on = None;
    drv.log.clear();
    let tok1 = leases
        .acquire_composite(&catalog, WIFI_OWNER, &GSPI_IDS, &mut drv)
        .unwrap();
    assert_eq!(
        leases.acquire_composite(&catalog, USB_OWNER, &[Id(PIO, 0)], &mut drv),
        Err(BUSY)
    );
    assert_eq!(leases.stop_composite(WIFI_OWNER, tok1, &mut drv), 0);
    // Stale token rejected after STOP.
    assert_eq!(leases.stop_composite(WIFI_OWNER, tok1, &mut drv), INVALID);

    // 3. Hung DMA during STOP quarantines entire composite lease and blocks reuse.
    let tok2 = leases
        .acquire_composite(&catalog, WIFI_OWNER, &GSPI_IDS, &mut drv)
        .unwrap();
    assert_ne!(tok1, tok2);
    drv.fail_quiesce_on = Some(Id(DMA, 0));
    assert_eq!(leases.stop_composite(WIFI_OWNER, tok2, &mut drv), BUSY);
    assert_eq!(leases.composite_claims(WIFI_OWNER, tok2).count(), 0);
    assert_eq!(
        leases.acquire_composite(&catalog, WIFI_OWNER, &GSPI_IDS, &mut drv),
        Err(BUSY)
    );
}
