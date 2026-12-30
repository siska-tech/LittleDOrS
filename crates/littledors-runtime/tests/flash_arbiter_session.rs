//! LFS-7.1: the session window API (`begin` / `check_active` / `fail` /
//! `end`) used by the firmware's `FlashWindow`, and the Core 1 hold for the
//! JEDEC read (`hold_core1` / `release_core1`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use littledors_runtime::flash_arbiter::{
    Arbiter, Board, Client, ClientId, Clock, Core1Gate, Fault, Part, Policy, Refusal, Timing,
    WindowKind,
};

const PART: Part = Part {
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
const BOARD: Board = Board {
    core1_pause_in_sram: true,
    core1_deadline_us: 100_000,
};

struct Ticks(u32, u32);

impl Clock for Ticks {
    fn now_us(&mut self) -> u32 {
        self.0 = self.0.wrapping_add(self.1);
        self.0
    }
}

struct Wall(Instant);

impl Clock for Wall {
    fn now_us(&mut self) -> u32 {
        self.0.elapsed().as_micros() as u32
    }
    fn relax(&mut self) {
        thread::yield_now();
    }
}

struct AcknowledgingClock<'a> {
    ticks: Ticks,
    gate: &'a Core1Gate,
    tolerance_us: u32,
    acknowledgements: u32,
}

impl Clock for AcknowledgingClock<'_> {
    fn now_us(&mut self) -> u32 {
        self.ticks.now_us()
    }

    fn relax(&mut self) {
        if let Some(generation) = self.gate.safe_point(self.tolerance_us) {
            assert!(self.gate.held(generation));
            self.acknowledgements += 1;
        }
    }
}

fn ready(arbiter: &mut Arbiter<'_, 1>) -> ClientId {
    arbiter.identify(PART.jedec, &[PART]).unwrap();
    let id = arbiter.register(LITTLEFS).unwrap();
    arbiter.set_policy(Policy::Maintenance);
    id
}

#[test]
fn session_checks_every_command_against_the_client_range() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    let id = ready(&mut arbiter);
    let clock = &mut Ticks(0, 10);
    arbiter.begin(id, WindowKind::Program, clock).unwrap();
    assert!(arbiter.is_active());
    assert_eq!(
        arbiter.check_active(WindowKind::Program, 0x8_0000, 256),
        Ok(())
    );
    assert_eq!(
        arbiter.check_active(WindowKind::Program, 0x1f_ff00, 256),
        Ok(())
    );
    arbiter.end();
    assert!(!arbiter.is_active());
    assert_eq!(arbiter.fault(), None);
    assert_eq!(arbiter.counters().granted, 1);
}

#[test]
fn out_of_window_command_is_an_anomaly_and_latches() {
    let cases = [
        (WindowKind::Program, 0x7_ff00, 256, Refusal::Range),
        (WindowKind::Program, 0x20_0000, 256, Refusal::Range),
        (WindowKind::Program, 0x8_0080, 256, Refusal::Alignment),
        (WindowKind::Erase, 0x8_0000, 4096, Refusal::ReadOnly), // kind not granted
    ];
    for (kind, offset, len, refusal) in cases {
        let gate = Core1Gate::new();
        let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
        let id = ready(&mut arbiter);
        arbiter
            .begin(id, WindowKind::Program, &mut Ticks(0, 10))
            .unwrap();
        assert_eq!(arbiter.check_active(kind, offset, len), Err(refusal));
        arbiter.end();
        assert_eq!(arbiter.fault(), Some(Fault::Operation));
        let refused = arbiter.begin(id, WindowKind::Program, &mut Ticks(0, 10));
        assert_eq!(refused, Err(Refusal::Faulted));
    }
}

#[test]
fn command_outside_any_window_is_refused() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    ready(&mut arbiter);
    assert_eq!(
        arbiter.check_active(WindowKind::Program, 0x8_0000, 256),
        Err(Refusal::ReadOnly)
    );
    assert_eq!(arbiter.fault(), Some(Fault::Operation));
}

#[test]
fn failed_command_latches_until_reset() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    let id = ready(&mut arbiter);
    arbiter
        .begin(id, WindowKind::Erase, &mut Ticks(0, 10))
        .unwrap();
    arbiter
        .check_active(WindowKind::Erase, 0x8_0000, 4096)
        .unwrap();
    arbiter.fail();
    arbiter.end();
    assert_eq!(arbiter.fault(), Some(Fault::Operation));
    arbiter.set_policy(Policy::ReadOnly);
    arbiter.set_policy(Policy::Maintenance);
    assert_eq!(
        arbiter.begin(id, WindowKind::Program, &mut Ticks(0, 10)),
        Err(Refusal::Faulted)
    );
    // The guard API sees the same latch.
    let refused = arbiter.open(id, WindowKind::Program, 0x8_0000, 256, &mut Ticks(0, 10));
    assert_eq!(refused.err(), Some(Refusal::Faulted));
}

#[test]
fn begin_while_active_abandons_and_refuses() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    let id = ready(&mut arbiter);
    arbiter
        .begin(id, WindowKind::Program, &mut Ticks(0, 10))
        .unwrap();
    let again = arbiter.begin(id, WindowKind::Program, &mut Ticks(0, 10));
    assert_eq!(again, Err(Refusal::Faulted));
    assert_eq!(arbiter.fault(), Some(Fault::Abandoned));
    assert!(!arbiter.is_active());
}

#[test]
fn session_refusals_follow_the_guard_order() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    let clock = &mut Ticks(0, 10);
    let id = arbiter.register(LITTLEFS).unwrap();
    assert_eq!(
        arbiter.begin(id, WindowKind::Program, clock),
        Err(Refusal::ReadOnly)
    );
    arbiter.set_policy(Policy::Maintenance);
    assert_eq!(
        arbiter.begin(id, WindowKind::Program, clock),
        Err(Refusal::PartNotAllowed)
    );
    // The Pico 2 case: a part read back but not on the (empty) allow list.
    assert_eq!(arbiter.identify(0x00ef_4016, &[]), None);
    assert_eq!(
        arbiter.begin(id, WindowKind::Program, clock),
        Err(Refusal::PartNotAllowed)
    );
    assert_eq!(arbiter.counters().refused, 3);
    assert_eq!(arbiter.fault(), None, "a refusal is not a fault");
}

#[test]
fn session_holds_core1_and_tolerance_applies() {
    let gate = Core1Gate::new();
    gate.core1_online();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    let id = ready(&mut arbiter);
    let stop = AtomicBool::new(false);
    let in_window = AtomicBool::new(false);
    let violations = AtomicU32::new(0);
    let (erase, programs) = thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                if in_window.load(Ordering::Acquire) {
                    violations.fetch_add(1, Ordering::Relaxed);
                }
                // A running realtime step tolerates 5 ms.
                if let Some(generation) = gate.safe_point(5_000) {
                    while gate.held(generation) {
                        std::hint::spin_loop();
                    }
                }
            }
        });
        let clock = &mut Wall(Instant::now());
        let erase = arbiter.begin(id, WindowKind::Erase, clock);
        let deadline = Instant::now() + Duration::from_millis(200);
        let programs = (|| {
            let mut programs = 0u32;
            while Instant::now() < deadline {
                arbiter.begin(id, WindowKind::Program, clock)?;
                in_window.store(true, Ordering::Release);
                let command = arbiter.check_active(WindowKind::Program, 0x8_0000, 256);
                in_window.store(false, Ordering::Release);
                arbiter.end();
                command?;
                programs += 1;
            }
            Ok::<_, Refusal>(programs)
        })();
        stop.store(true, Ordering::Release);
        (erase, programs)
    });
    let programs = programs.unwrap();
    assert_eq!(erase, Err(Refusal::Core1Tolerance));
    assert!(programs > 10, "{programs} windows");
    assert_eq!(violations.load(Ordering::Relaxed), 0);
    assert_eq!(arbiter.fault(), None);
}

#[test]
fn core1_hold_for_jedec_read() {
    // Core 1 offline: no handshake, nothing posted.
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(BOARD, &gate);
    arbiter.hold_core1(100, &mut Ticks(0, 10)).unwrap();
    arbiter.release_core1();
    assert!(gate.safe_point(u32::MAX).is_none());

    // Core 1 online, silent: timeout, withdrawn, no fault.
    gate.core1_online();
    let refused = arbiter.hold_core1(100, &mut Ticks(0, 40_000));
    assert_eq!(refused, Err(Refusal::Core1Timeout));
    assert!(gate.safe_point(u32::MAX).is_none());
    assert_eq!(arbiter.fault(), None);

    // Core 1 online with a flash-resident pause path: refused.
    let unsafe_board = Board {
        core1_pause_in_sram: false,
        ..BOARD
    };
    let mut other = Arbiter::<1>::new(unsafe_board, &gate);
    assert_eq!(
        other.hold_core1(100, &mut Ticks(0, 10)),
        Err(Refusal::Core1Unsafe)
    );

    // Core 1 online and responsive (tolerance 0 while a step runs): a
    // non-zero hold is refused, a zero one is acknowledged and released.
    let clock = &mut AcknowledgingClock {
        ticks: Ticks(0, 10),
        gate: &gate,
        tolerance_us: 0,
        acknowledgements: 0,
    };
    assert_eq!(arbiter.hold_core1(1, clock), Err(Refusal::Core1Tolerance));
    arbiter.hold_core1(0, clock).unwrap();
    assert!(arbiter.is_active());
    arbiter.release_core1();
    assert_eq!(clock.acknowledgements, 2);
    assert!(gate.safe_point(u32::MAX).is_none());
    assert_eq!(arbiter.fault(), None);
}

#[test]
fn build_time_client_table() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::with_clients(BOARD, &gate, [LITTLEFS]);
    arbiter.identify(PART.jedec, &[PART]).unwrap();
    arbiter.set_policy(Policy::Maintenance);
    let id = ClientId::slot(0);
    arbiter
        .begin(id, WindowKind::Erase, &mut Ticks(0, 10))
        .unwrap();
    assert_eq!(
        arbiter.check_active(WindowKind::Erase, 0x1f_f000, 4096),
        Ok(())
    );
    arbiter.end();
    // The table is full: a runtime registration is refused.
    assert_eq!(
        arbiter.register(Client {
            name: "OTHER",
            start: 0x1000,
            end: 0x2000
        }),
        Err(littledors_runtime::flash_arbiter::RegisterError::Full)
    );
    // An unknown slot is refused like any unknown client.
    let refused = arbiter.begin(ClientId::slot(1), WindowKind::Program, &mut Ticks(0, 10));
    assert_eq!(refused, Err(Refusal::UnknownClient));
}

#[test]
#[should_panic(expected = "client ranges overlap")]
fn build_time_client_table_rejects_overlap() {
    let gate = Core1Gate::new();
    let other = Client {
        name: "OTHER",
        start: 0x1f_0000,
        end: 0x21_0000,
    };
    let _ = Arbiter::<2>::with_clients(BOARD, &gate, [LITTLEFS, other]);
}

#[test]
fn without_core1_the_gate_is_never_consulted() {
    // `CORE1 = false` (RP2040 LittleDOʳS never starts Core 1): even an online
    // gate is not posted to.
    let gate = Core1Gate::new();
    gate.core1_online();
    let mut arbiter = Arbiter::<1, false>::with_clients(BOARD, &gate, [LITTLEFS]);
    arbiter.identify(PART.jedec, &[PART]).unwrap();
    arbiter.set_policy(Policy::Maintenance);
    arbiter
        .begin(ClientId::slot(0), WindowKind::Program, &mut Ticks(0, 10))
        .unwrap();
    assert!(gate.safe_point(u32::MAX).is_none(), "nothing posted");
    arbiter.end();
}
