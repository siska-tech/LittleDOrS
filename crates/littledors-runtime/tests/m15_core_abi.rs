//! Phase 11 M1.5 host qualification for Proposal P1 (gSPI async ABI + composite
//! Resource Lease), Proposal P3 (UART RX ring + explicit Error Contract), and
//! Flash Arbiter QuiesceHook end-to-end lifecycle & quarantine.

use littledors_runtime::{
    flash_arbiter::{
        Arbiter, Board, Client, Clock, Core1Gate, Part, Policy, QuiesceHook, QuiesceRefusal,
        Timing, WindowKind,
    },
    net_core::{
        GSPI_TIMEOUT_US, GSPI_VERSION, GspiHardware, GspiSupervisor, UartRxRing,
        cyw43_gspi_catalog, gspi_op, uart_err, uart_p3_op,
    },
    resources::{CompositeDriver, Id, Leases},
    xip,
};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE};

const WIFI_OWNER: u32 = 0x5749_4649;

struct MockComposite {
    prepared: usize,
    released: usize,
    fail_quiesce: bool,
}

impl CompositeDriver for MockComposite {
    fn prepare(&mut self, _: u32, _: Id) -> Result<(), i32> {
        self.prepared += 1;
        Ok(())
    }
    fn quiesce(&mut self, _: u32, _: Id) -> bool {
        !self.fail_quiesce
    }
    fn release(&mut self, _: u32, _: Id) {
        self.released += 1;
    }
}

struct MockGspiHw {
    power_on: bool,
    pending_polls: u8,
    rx_word: u32,
    aborts: u32,
    quiesce_ok: bool,
}

impl MockGspiHw {
    fn new() -> Self {
        Self {
            power_on: false,
            pending_polls: 0,
            rx_word: 0xfeed_bead,
            aborts: 0,
            quiesce_ok: true,
        }
    }
}

impl GspiHardware for MockGspiHw {
    fn start(&mut self, _tx_words: &[u32], _rx_words: usize) -> Result<(), i32> {
        if !self.power_on {
            return Err(IO);
        }
        Ok(())
    }
    fn poll(&mut self, rx_out: &mut [u32]) -> Result<Option<u32>, i32> {
        if self.pending_polls > 0 {
            self.pending_polls -= 1;
            return Ok(None);
        }
        for w in rx_out.iter_mut() {
            *w = self.rx_word;
        }
        Ok(Some(0x1234))
    }
    fn abort_and_quiesce(&mut self) -> bool {
        self.aborts += 1;
        self.quiesce_ok
    }
    fn set_power(&mut self, on: bool) -> Result<(), i32> {
        self.power_on = on;
        Ok(())
    }
}

#[test]
fn proposal_p1_async_gspi_lifecycle_timeout_busyflash_and_quarantine() {
    let catalog = cyw43_gspi_catalog(&[WIFI_OWNER]);
    let mut leases = Leases::<16>::new();
    let mut drv = MockComposite {
        prepared: 0,
        released: 0,
        fail_quiesce: false,
    };
    let mut hw = MockGspiHw::new();
    let mut gspi = GspiSupervisor::new(Some((0x102c_0000, 233_472)));

    // 1. DISCOVER outside INIT must fail (INVALID).
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            0,
            gspi_op::DISCOVER,
            &GSPI_VERSION,
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        INVALID
    );

    // 2. DISCOVER inside INIT acquires all 8 composite resources.
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            true,
            0,
            gspi_op::DISCOVER,
            &GSPI_VERSION,
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    assert_eq!(drv.prepared, 8);

    // 3. BUNDLE returns LDW1 read-only XIP extent address & length.
    let mut bundle = [0u8; 8];
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            10,
            gspi_op::BUNDLE,
            &[],
            &mut bundle,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    assert_eq!(u32::from_le_bytes(bundle[0..4].try_into().unwrap()), 0x102c_0000);
    assert_eq!(u32::from_le_bytes(bundle[4..8].try_into().unwrap()), 233_472);

    // 4. POWER(1), async SUBMIT -> POLL(BUSY) -> POLL(Ready), EVENT latch.
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            20,
            gspi_op::POWER,
            &[1],
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    hw.pending_polls = 1;
    let cmd = (0u32 << 31) | (0u32 << 28) | 4u32; // read 4 B func 0
    let mut ticket = [0u8; 4];
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            100,
            gspi_op::SUBMIT,
            &cmd.to_le_bytes(),
            &mut ticket,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    // Second concurrent SUBMIT returns BUSY.
    let mut ticket2 = [0u8; 4];
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            101,
            gspi_op::SUBMIT,
            &cmd.to_le_bytes(),
            &mut ticket2,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        BUSY
    );
    // POWER(0) while in-flight returns BUSY.
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            102,
            gspi_op::POWER,
            &[0],
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        BUSY
    );
    let mut rx = [0u8; 4];
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            150,
            gspi_op::POLL,
            &ticket,
            &mut rx,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        BUSY
    );
    let status = gspi.dispatch(
        WIFI_OWNER,
        false,
        200,
        gspi_op::POLL,
        &ticket,
        &mut rx,
        &mut leases,
        &catalog,
        &mut drv,
        &mut hw,
    );
    assert_eq!(status, 0x1234);
    assert_eq!(u32::from_le_bytes(rx), 0xfeed_bead);

    // 5. WL_HOST_WAKE IRQ latch consumed via EVENT.
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            210,
            gspi_op::EVENT,
            &[],
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        BUSY
    );
    gspi.record_wake_irq();
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            211,
            gspi_op::EVENT,
            &[],
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );

    // 6. 20 ms timeout aborts bus transfer and returns IO.
    hw.pending_polls = 10;
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            1_000,
            gspi_op::SUBMIT,
            &cmd.to_le_bytes(),
            &mut ticket,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            1_000 + GSPI_TIMEOUT_US,
            gspi_op::POLL,
            &ticket,
            &mut rx,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        IO
    );
    assert_eq!(hw.aborts, 1);

    // 7. Flash Arbiter QuiesceHook integration: quiesce -> BusyFlash -> window -> resume.
    struct LiveHook<'a> {
        gspi: &'a mut GspiSupervisor,
        hw: &'a mut MockGspiHw,
    }
    impl QuiesceHook for LiveHook<'_> {
        fn quiesce(&mut self, _: WindowKind) -> bool {
            self.gspi.quiesce_for_flash(self.hw)
        }
        fn resume(&mut self) {
            self.gspi.resume_after_flash();
        }
    }
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1, false>::new(
        Board {
            core1_pause_in_sram: false,
            core1_deadline_us: 100_000,
        },
        &gate,
    );
    arbiter.identify(
        0x00ef_4015,
        &[Part {
            jedec: 0x00ef_4015,
            bytes: 2 * 1024 * 1024,
            timing: Timing {
                program_us: 3_000,
                erase_us: 400_000,
            },
        }],
    );
    let lfs = arbiter
        .register(Client {
            name: "LITTLEFS",
            start: 0x4_0000,
            end: 0x18_0000,
        })
        .unwrap();
    arbiter.set_policy(Policy::Maintenance);

    // Arm an in-flight transfer before Flash window: QuiesceHook must abort it cleanly.
    hw.pending_polls = 5;
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            50_000,
            gspi_op::SUBMIT,
            &cmd.to_le_bytes(),
            &mut ticket,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    let mut hook = LiveHook {
        gspi: &mut gspi,
        hw: &mut hw,
    };
    struct ZeroClock;
    impl Clock for ZeroClock {
        fn now_us(&mut self) -> u32 {
            0
        }
    }
    let outcome = arbiter.run_quiesced(
        lfs,
        WindowKind::Program,
        0x4_0000,
        256,
        &mut ZeroClock,
        &mut hook,
        || Ok::<(), ()>(()),
    );
    assert_eq!(outcome, Ok(Ok(())));
    assert!(!gspi.has_in_flight());

    // 8. Graceful STOP releases all 8 resources; stuck DMA during Flash quiesce quarantines + HELD.
    assert_eq!(gspi.stop_owner(WIFI_OWNER, &mut leases, &mut drv, &mut hw), 0);
    assert_eq!(drv.released, 8);
    assert!(!hw.power_on);
    assert_eq!(gspi.owner(), None);

    // Re-acquire and simulate hung DMA during Erase quiesce -> ServiceNotQuiet + quarantine + XIP HELD.
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            true,
            60_000,
            gspi_op::DISCOVER,
            &GSPI_VERSION,
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            60_001,
            gspi_op::POWER,
            &[1],
            &mut [],
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            60_002,
            gspi_op::SUBMIT,
            &cmd.to_le_bytes(),
            &mut ticket,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        0
    );
    hw.quiesce_ok = false;
    let mut xip_leases = xip::Leases::new();
    let xip_gen = xip_leases.acquire_mapped(2, 28_672).unwrap();
    let mut hook = LiveHook {
        gspi: &mut gspi,
        hw: &mut hw,
    };
    let refused: Result<Result<(), ()>, QuiesceRefusal> = arbiter.run_quiesced(
        lfs,
        WindowKind::Erase,
        0x4_0000,
        4096,
        &mut ZeroClock,
        &mut hook,
        || panic!("Flash must not execute when gSPI quiesce fails"),
    );
    assert_eq!(refused, Err(QuiesceRefusal::ServiceNotQuiet));
    assert!(gspi.is_quarantined());
    xip_leases.hold(2, xip_gen).unwrap();
    assert_eq!(xip_leases.inventory(), (0, 1, 1));
    assert_eq!(
        gspi.dispatch(
            WIFI_OWNER,
            false,
            60_100,
            gspi_op::BUNDLE,
            &[],
            &mut bundle,
            &mut leases,
            &catalog,
            &mut drv,
            &mut hw,
        ),
        BUSY
    );
    let _ = NO_RESOURCE;
}

#[test]
fn proposal_p3_uart_rx_ring_distinguishes_clean_idle_from_line_errors_and_overruns() {
    let mut ring = UartRxRing::<32>::new();
    let mut out = [0u8; 20];

    // 1. Clean idle: 0 bytes returned AND flags == 0 (distinguishable from line error!).
    assert_eq!(ring.dispatch(uart_p3_op::RING_READ, &mut out), 0);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), uart_err::NONE);
    assert_eq!(u16::from_le_bytes([out[2], out[3]]), 0);

    // 2. Normal burst absorbed without overrun (e.g., AT reply during 10 ms STEP gap).
    for &b in b"\r\nOK\r\n" {
        ring.push_from_irq(b, uart_err::NONE);
    }
    let n = ring.dispatch(uart_p3_op::RING_READ, &mut out);
    assert_eq!(n, 6);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), uart_err::NONE);
    assert_eq!(&out[4..10], b"\r\nOK\r\n");

    // 3. Framing error drops corrupted byte and sets FRAMING flag without confusing as idle.
    ring.push_from_irq(0xff, uart_err::FRAMING);
    let mut status = [0u8; 8];
    assert_eq!(ring.dispatch(uart_p3_op::RING_STATUS, &mut status), 0);
    assert_eq!(u16::from_le_bytes([status[0], status[1]]), 0); // 0 bytes queued
    assert_eq!(u16::from_le_bytes([status[2], status[3]]), uart_err::FRAMING);
    assert_eq!(ring.dispatch(uart_p3_op::RING_READ, &mut out), 0);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), uart_err::FRAMING);

    // 4. Subsequent read clears latched error back to clean idle.
    assert_eq!(ring.dispatch(uart_p3_op::RING_READ, &mut out), 0);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), uart_err::NONE);

    // 5. Ring overflow sets RING_OVERRUN and counts exact dropped bytes.
    for i in 0u8..40 {
        ring.push_from_irq(i, uart_err::NONE);
    }
    assert_eq!(ring.total_overruns(), 8);
    let n1 = ring.dispatch(uart_p3_op::RING_READ, &mut out);
    assert_eq!(n1, 16);
    assert_eq!(u16::from_le_bytes([out[0], out[1]]), uart_err::RING_OVERRUN);
    assert_eq!(u16::from_le_bytes([out[2], out[3]]), 8);
    assert_eq!(out[4], 0);
    assert_eq!(out[19], 15);
}
