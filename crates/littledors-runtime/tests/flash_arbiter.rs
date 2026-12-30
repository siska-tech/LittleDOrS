//! LFS-7 WP-02 host PoC: Core Flash Arbiter and Core 1 quiescence handshake.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use littledors_runtime::flash_arbiter::{
    Arbiter, Board, Client, Clock, Core1Gate, Fault, Part, Policy, Refusal, RegisterError, Timing,
    WindowKind,
};

const W25Q16JV: Part = Part {
    jedec: 0x00ef_4015,
    bytes: 2 * 1024 * 1024,
    timing: Timing {
        program_us: 3_000,
        erase_us: 400_000,
    },
};
const LITTLEFS: Client = Client {
    name: "LITTLEFS",
    start: 0x8_0000,
    end: 0x20_0000,
};
const SAFE_BOARD: Board = Board {
    core1_pause_in_sram: true,
    core1_deadline_us: 100_000,
};

/// Simulated clock: every reading advances by `step` microseconds.
struct Ticks {
    now: u32,
    step: u32,
}

impl Clock for Ticks {
    fn now_us(&mut self) -> u32 {
        self.now = self.now.wrapping_add(self.step);
        self.now
    }
}

/// Wall clock for the two-thread runs.
struct Wall(Instant);

impl Clock for Wall {
    fn now_us(&mut self) -> u32 {
        self.0.elapsed().as_micros() as u32
    }
    fn relax(&mut self) {
        thread::yield_now();
    }
}

fn ticks() -> Ticks {
    Ticks { now: 0, step: 10 }
}

/// Runs Core 1 at a preselected logical scheduling point. A grant keeps the
/// selected generation parked until release, including across clock wrap.
struct ScheduledCore1<'a> {
    gate: &'a Core1Gate,
    clock: Ticks,
    tolerance_us: u32,
    parked: Option<u32>,
}

impl Clock for ScheduledCore1<'_> {
    fn now_us(&mut self) -> u32 {
        self.clock.now_us()
    }

    fn relax(&mut self) {
        assert!(
            self.parked
                .is_none_or(|generation| !self.gate.held(generation))
        );
        self.parked = self.gate.safe_point(self.tolerance_us);
    }
}

#[test]
fn deterministic_timeout_then_park_and_release_across_clock_wrap() {
    let gate = Core1Gate::new();
    gate.core1_online();
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    let mut missed = Ticks {
        now: u32::MAX - 70_000,
        step: 40_000,
    };
    assert_eq!(
        arbiter
            .open(id, WindowKind::Program, 0x8_0000, 256, &mut missed)
            .err(),
        Some(Refusal::Core1Timeout)
    );
    assert_eq!(gate.safe_point(5_000), None);

    let mut scheduled = ScheduledCore1 {
        gate: &gate,
        clock: ticks(),
        tolerance_us: 5_000,
        parked: None,
    };
    assert_eq!(
        arbiter
            .open(id, WindowKind::Erase, 0x8_0000, 4096, &mut scheduled)
            .err(),
        Some(Refusal::Core1Tolerance)
    );
    assert_eq!(scheduled.parked, Some(2));
    assert!(!gate.held(2));
    let window = arbiter
        .open(id, WindowKind::Program, 0x8_0000, 256, &mut scheduled)
        .unwrap();
    assert_eq!(scheduled.parked, Some(3));
    assert!(gate.held(3) && window.holds_core1());
    drop(window);
    assert!(!gate.held(3));
    assert_eq!(arbiter.fault(), Some(Fault::Abandoned));
}

fn granted<const N: usize>(
    arbiter: &mut Arbiter<'_, N>,
) -> littledors_runtime::flash_arbiter::ClientId {
    arbiter.identify(W25Q16JV.jedec, &[W25Q16JV]);
    let id = arbiter.register(LITTLEFS).unwrap();
    arbiter.set_policy(Policy::Maintenance);
    id
}

#[test]
fn refusal_order_policy_part_range_alignment() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<2>::new(SAFE_BOARD, &gate);
    let id = arbiter.register(LITTLEFS).unwrap();
    let mut clock = ticks();
    let erase = |a: &mut Arbiter<'_, 2>, offset, clock: &mut Ticks| {
        a.open(id, WindowKind::Erase, offset, 4096, clock)
            .map(|w| w.close::<()>(Ok(())))
            .err()
    };
    assert_eq!(
        erase(&mut arbiter, 0x8_0000, &mut clock),
        Some(Refusal::ReadOnly)
    );
    arbiter.set_policy(Policy::Maintenance);
    assert_eq!(
        erase(&mut arbiter, 0x8_0000, &mut clock),
        Some(Refusal::PartNotAllowed)
    );
    // An unknown ID or a failed probe (0) leaves the part unidentified.
    assert_eq!(arbiter.identify(0x00ef_4016, &[W25Q16JV]), None);
    assert_eq!(
        arbiter.identify(
            0,
            &[Part {
                jedec: 0,
                ..W25Q16JV
            }]
        ),
        None
    );
    assert_eq!(
        erase(&mut arbiter, 0x8_0000, &mut clock),
        Some(Refusal::PartNotAllowed)
    );
    arbiter.identify(W25Q16JV.jedec, &[W25Q16JV]).unwrap();
    assert_eq!(erase(&mut arbiter, 0x8_0000, &mut clock), None);
    // Firmware region, the XIP module extents and a straddling sector.
    assert_eq!(
        erase(&mut arbiter, 0x7_f000, &mut clock),
        Some(Refusal::Range)
    );
    assert_eq!(
        erase(&mut arbiter, 0x20_0000, &mut clock),
        Some(Refusal::Range)
    );
    assert_eq!(
        erase(&mut arbiter, 0xffff_f000, &mut clock),
        Some(Refusal::Range)
    );
    assert_eq!(
        erase(&mut arbiter, 0x8_0100, &mut clock),
        Some(Refusal::Alignment)
    );
    let program = arbiter.open(id, WindowKind::Program, 0x8_0000, 512, &mut clock);
    assert_eq!(program.err(), Some(Refusal::Alignment));
    let stranger = Arbiter::<2>::new(SAFE_BOARD, &gate)
        .register(LITTLEFS)
        .unwrap();
    let mut other = Arbiter::<2>::new(SAFE_BOARD, &gate);
    other.identify(W25Q16JV.jedec, &[W25Q16JV]);
    other.set_policy(Policy::Maintenance);
    let refused = other.open(stranger, WindowKind::Program, 0x8_0000, 256, &mut clock);
    assert_eq!(refused.err(), Some(Refusal::UnknownClient));
    let counters = arbiter.counters();
    assert_eq!((counters.granted, counters.refused), (1, 8));
}

#[test]
fn clients_are_disjoint_sector_ranges_inside_the_part() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<2>::new(SAFE_BOARD, &gate);
    arbiter.identify(W25Q16JV.jedec, &[W25Q16JV]);
    arbiter.register(LITTLEFS).unwrap();
    let client = |start, end| Client {
        name: "OTHER",
        start,
        end,
    };
    assert_eq!(
        arbiter.register(client(0x7_0000, 0x8_1000)),
        Err(RegisterError::Overlap)
    );
    assert_eq!(
        arbiter.register(client(0x1000, 0x1000)),
        Err(RegisterError::Empty)
    );
    assert_eq!(
        arbiter.register(client(0x1000, 0x1800)),
        Err(RegisterError::Unaligned)
    );
    assert_eq!(
        arbiter.register(client(0x20_0000, 0x40_1000)),
        Err(RegisterError::OutsidePart)
    );
    arbiter.register(client(0x7_0000, 0x8_0000)).unwrap();
    assert_eq!(
        arbiter.register(client(0x6_0000, 0x7_0000)),
        Err(RegisterError::Full)
    );
}

#[test]
fn core1_offline_needs_no_handshake() {
    let gate = Core1Gate::new();
    let board = Board {
        core1_pause_in_sram: false,
        ..SAFE_BOARD
    };
    let mut arbiter = Arbiter::<1>::new(board, &gate);
    let id = granted(&mut arbiter);
    let window = arbiter
        .open(id, WindowKind::Erase, 0x8_0000, 4096, &mut ticks())
        .unwrap();
    assert!(!window.holds_core1());
    window.close::<()>(Ok(())).unwrap();
}

#[test]
fn core1_running_with_flash_resident_pause_is_refused() {
    // Today's RP2350 build: embassy-rp 0.10's SIO_IRQ_FIFO is in flash.
    let gate = Core1Gate::new();
    gate.core1_online();
    let board = Board {
        core1_pause_in_sram: false,
        ..SAFE_BOARD
    };
    let mut arbiter = Arbiter::<1>::new(board, &gate);
    let id = granted(&mut arbiter);
    let refused = arbiter.open(id, WindowKind::Program, 0x8_0000, 256, &mut ticks());
    assert_eq!(refused.err(), Some(Refusal::Core1Unsafe));
    assert!(gate.safe_point(u32::MAX).is_none(), "no request was posted");
}

#[test]
fn core1_timeout_withdraws_and_a_late_ack_is_ignored() {
    let gate = Core1Gate::new();
    gate.core1_online();
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    let mut clock = Ticks {
        now: 0,
        step: 40_000,
    };
    let refused = arbiter.open(id, WindowKind::Program, 0x8_0000, 256, &mut clock);
    assert_eq!(refused.err(), Some(Refusal::Core1Timeout));
    assert_eq!(arbiter.counters().core1_timeouts, 1);
    // Core 1 reaches its safe point only now: nothing is pending.
    assert!(gate.safe_point(u32::MAX).is_none());
    // The next request is a new generation and is acknowledged normally.
    let core1 = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            loop {
                if let Some(generation) = gate.safe_point(u32::MAX) {
                    while gate.held(generation) {
                        thread::yield_now();
                    }
                    return generation;
                }
                thread::yield_now();
            }
        });
        let window = arbiter
            .open(
                id,
                WindowKind::Program,
                0x8_0000,
                256,
                &mut Wall(Instant::now()),
            )
            .unwrap();
        assert!(window.holds_core1());
        window.close::<()>(Ok(())).unwrap();
        handle.join().unwrap()
    });
    assert_eq!(core1, 2);
}

#[test]
fn erase_longer_than_core1_tolerance_is_refused_program_fits() {
    let gate = Core1Gate::new();
    gate.core1_online();
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    // A realtime worker that tolerates a 5 ms pause.
    let stop = AtomicBool::new(false);
    let results = thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let mut acks = 0;
            while !stop.load(Ordering::Acquire) {
                if let Some(generation) = gate.safe_point(5_000) {
                    acks += 1;
                    while gate.held(generation) {
                        thread::yield_now();
                    }
                }
                thread::yield_now();
            }
            acks
        });
        let mut clock = Wall(Instant::now());
        let erase = arbiter
            .open(id, WindowKind::Erase, 0x8_0000, 4096, &mut clock)
            .err();
        let program = arbiter
            .open(id, WindowKind::Program, 0x8_0000, 256, &mut clock)
            .map(|window| window.close::<()>(Ok(())));
        stop.store(true, Ordering::Release);
        (erase, program, worker.join().unwrap())
    });
    assert_eq!(results.0, Some(Refusal::Core1Tolerance));
    assert_eq!(results.1, Ok(Ok(())));
    assert_eq!(results.2, 2, "both requests were acknowledged");
}

#[test]
fn failed_or_abandoned_window_latches_until_reset() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    let window = arbiter
        .open(id, WindowKind::Program, 0x8_0000, 256, &mut ticks())
        .unwrap();
    assert_eq!(window.close(Err("ROM error")), Err("ROM error"));
    assert_eq!(arbiter.fault(), Some(Fault::Operation));
    let refused = arbiter.open(id, WindowKind::Program, 0x8_0100, 256, &mut ticks());
    assert_eq!(refused.err(), Some(Refusal::Faulted));
    // Re-granting the policy does not clear the latch.
    arbiter.set_policy(Policy::ReadOnly);
    arbiter.set_policy(Policy::Maintenance);
    let refused = arbiter.open(id, WindowKind::Program, 0x8_0100, 256, &mut ticks());
    assert_eq!(refused.err(), Some(Refusal::Faulted));

    let mut fresh = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut fresh);
    drop(
        fresh
            .open(id, WindowKind::Program, 0x8_0000, 256, &mut ticks())
            .unwrap(),
    );
    assert_eq!(fresh.fault(), Some(Fault::Abandoned));
}

#[test]
fn abandoned_window_still_releases_core1() {
    let gate = Arc::new(Core1Gate::new());
    gate.core1_online();
    let released = Arc::new(AtomicU32::new(0));
    let worker = {
        let (gate, released) = (gate.clone(), released.clone());
        thread::spawn(move || {
            loop {
                if let Some(generation) = gate.safe_point(u32::MAX) {
                    while gate.held(generation) {
                        thread::yield_now();
                    }
                    released.store(generation, Ordering::Release);
                    return;
                }
                thread::yield_now();
            }
        })
    };
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    let window = arbiter
        .open(
            id,
            WindowKind::Erase,
            0x8_0000,
            4096,
            &mut Wall(Instant::now()),
        )
        .unwrap();
    drop(window);
    worker.join().unwrap();
    assert_eq!(released.load(Ordering::Acquire), 1);
    assert_eq!(arbiter.fault(), Some(Fault::Abandoned));
}

/// Two threads, many windows: Core 1 is never "running" (outside `held`)
/// while Core 0 is inside a window, and every window releases it.
#[test]
fn handshake_exclusion_under_contention() {
    let gate = Core1Gate::new();
    gate.core1_online();
    let in_window = AtomicBool::new(false);
    let violations = AtomicU32::new(0);
    let stop = AtomicBool::new(false);
    let mut arbiter = Arbiter::<1>::new(SAFE_BOARD, &gate);
    let id = granted(&mut arbiter);
    let windows = thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                // A "realtime step": must never overlap a window.
                if in_window.load(Ordering::Acquire) {
                    violations.fetch_add(1, Ordering::Relaxed);
                }
                if let Some(generation) = gate.safe_point(u32::MAX) {
                    while gate.held(generation) {
                        std::hint::spin_loop();
                    }
                }
            }
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut clock = Wall(Instant::now());
        let mut windows = 0u32;
        while Instant::now() < deadline {
            let window = arbiter
                .open(id, WindowKind::Program, 0x8_0000, 256, &mut clock)
                .unwrap();
            in_window.store(true, Ordering::Release);
            std::hint::spin_loop();
            in_window.store(false, Ordering::Release);
            window.close::<()>(Ok(())).unwrap();
            windows += 1;
        }
        stop.store(true, Ordering::Release);
        windows
    });
    assert!(windows > 10, "{windows} windows");
    assert_eq!(violations.load(Ordering::Relaxed), 0);
    assert_eq!(arbiter.counters().granted, windows);
}
