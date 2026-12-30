use super::*;
use crate::flash_arbiter::{
    Arbiter, Board, Client, Clock, Core1Gate, Part, Policy, Timing, WindowKind,
};
use crate::resources::{Capability, CompositeDriver, Id, Leases};
use littledors_sdk::{
    BUSY, INVALID, IO,
    resource::{DMA, EXCLUSIVE, PIO_SM, UART, USB},
};

const DMA0: Id = Id(DMA, 0);
const PIO0: Id = Id(PIO_SM, 0);
const UART0: Id = Id(UART, 0);
const USB0: Id = Id(USB, 0);
const fn exclusive(id: Id) -> Capability {
    Capability {
        id,
        modes: EXCLUSIVE,
        owners: &[],
    }
}

const CATALOG: [Capability; 4] = [
    exclusive(DMA0),
    exclusive(PIO0),
    exclusive(UART0),
    exclusive(USB0),
];

fn ready_to_wait() -> Snapshot {
    Snapshot {
        now: 10,
        exit_margin: 4,
        event_wake: true,
        timer_wake: true,
        ..Snapshot::default()
    }
}

fn bits(flags: &[Constraint]) -> Constraints {
    let mut result = Constraints::default();
    for &flag in flags {
        result.insert(flag);
    }
    result
}

#[test]
fn idle_by_default_without_a_policy_and_ready_work_wins() {
    let mut state = ready_to_wait();
    assert_eq!(state.prepare(None), Ok(IdlePlan { alarm: None }));
    assert_eq!(state.prepare(Some(State::Idle)), state.prepare(None));
    assert_eq!(
        state.prepare(Some(State::Active)),
        Err(Refusal::ActiveRequested)
    );
    state.ready = true;
    assert_eq!(state.prepare(None), Err(Refusal::Ready));
    state.ready = false;
    state.event_wake = false;
    assert_eq!(state.prepare(None), Err(Refusal::NoWake));
}

#[test]
fn earliest_deadline_limits_idle_and_requires_an_alarm() {
    let mut state = ready_to_wait();
    let deadlines = [75, 24, 50, 65]; // executor, audio, watchdog, service
    state.deadline = deadlines.into_iter().min();
    let plan = state.prepare(None).unwrap();
    assert_eq!(plan.alarm, Some(20));
    state.now = 20;
    assert_eq!(plan.recheck(state), Err(Refusal::Deadline));
    state.now = 11;
    state.deadline = Some(18);
    assert_eq!(plan.recheck(state), Err(Refusal::Changed));
    state.timer_wake = false;
    assert_eq!(state.prepare(None), Err(Refusal::NoWake));
    state.timer_wake = true;
    state.deadline = Some(2);
    assert_eq!(state.prepare(None), Err(Refusal::Deadline));
}

#[test]
fn simultaneous_constraints_require_independent_retention() {
    let mut state = ready_to_wait();
    state.required = bits(&[
        Constraint::Dma,
        Constraint::Audio,
        Constraint::Display,
        Constraint::Psram,
        Constraint::Core1,
        Constraint::XipExtent,
    ]);
    state.retained_in_idle = bits(&[
        Constraint::Dma,
        Constraint::Display,
        Constraint::Psram,
        Constraint::Core1,
        Constraint::XipExtent,
    ]);
    assert_eq!(
        state.prepare(None),
        Err(Refusal::Busy(bits(&[Constraint::Audio])))
    );
    state.retained_in_idle.insert(Constraint::Audio);
    let plan = state.prepare(None).unwrap();
    state.retained_in_idle = Constraints::default();
    assert_eq!(plan.recheck(state), Err(Refusal::Busy(state.required)));
    for intent in [State::LightSleep, State::DeepSleep, State::Off] {
        assert_eq!(state.prepare(Some(intent)), Err(Refusal::Unsupported));
        assert_eq!(
            ready_to_wait().prepare(Some(intent)),
            Err(Refusal::Unsupported)
        );
    }
}

#[derive(Default)]
struct Driver {
    fail_init: bool,
    fail_stop: bool,
    released: usize,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
        if self.fail_init && id == PIO0 {
            Err(IO)
        } else {
            Ok(())
        }
    }

    fn quiesce(&mut self, _: u32, _: Id) -> bool {
        !self.fail_stop
    }

    fn release(&mut self, _: u32, _: Id) {
        self.released += 1;
    }
}

#[test]
fn only_confirmed_stop_reclaims_the_matching_binding() {
    let mut leases = Leases::<4>::new();
    let mut driver = Driver::default();
    let old = leases
        .acquire_composite(&CATALOG, 1, &[DMA0, PIO0], &mut driver)
        .unwrap();
    let serial = leases
        .acquire_composite(&CATALOG, 2, &[UART0, USB0], &mut driver)
        .unwrap();
    assert_eq!(
        leases.power_constraints(),
        bits(&[
            Constraint::Dma,
            Constraint::Pio,
            Constraint::Serial,
            Constraint::Usb
        ])
    );
    assert_eq!(leases.stop_composite(1, old, &mut driver), 0);
    assert_eq!(driver.released, 2);
    assert_eq!(
        leases.power_constraints(),
        bits(&[Constraint::Serial, Constraint::Usb])
    );
    let new = leases
        .acquire_composite(&CATALOG, 1, &[DMA0], &mut driver)
        .unwrap();
    assert_ne!(new, old);
    assert_eq!(leases.stop_composite(1, old, &mut driver), INVALID);
    assert_eq!(leases.stop_composite(2, new, &mut driver), INVALID);
    assert_eq!(leases.release_binding(1, new), INVALID);
    assert_eq!(
        leases.power_constraints(),
        bits(&[Constraint::Dma, Constraint::Serial, Constraint::Usb])
    );
    assert_eq!(leases.stop_composite(1, new, &mut driver), 0);
    assert_eq!(leases.stop_composite(2, serial, &mut driver), 0);
    assert_eq!(leases.power_constraints(), Constraints::default());
}

#[test]
fn failed_stop_retains_constraint_after_owner_is_revoked() {
    let mut leases = Leases::<3>::new();
    let mut driver = Driver {
        fail_stop: true,
        ..Driver::default()
    };
    let token = leases
        .acquire_composite(&CATALOG, 1, &[DMA0, PIO0], &mut driver)
        .unwrap();
    assert_eq!(leases.stop_composite(1, token, &mut driver), BUSY);
    assert_eq!(leases.composite_claims(1, token).count(), 0);
    assert_eq!(leases.stop_composite(1, token, &mut driver), INVALID);
    assert_eq!(
        leases.acquire_composite(&CATALOG, 2, &[DMA0], &mut driver),
        Err(BUSY)
    );
    let mut state = ready_to_wait();
    state.retained_in_idle = bits(&[Constraint::Dma, Constraint::Pio, Constraint::Uncertain]);
    state.required = leases.power_constraints();
    assert_eq!(state.required, state.retained_in_idle);
    assert_eq!(
        state.prepare(None),
        Err(Refusal::Busy(bits(&[Constraint::Uncertain])))
    );
    assert_eq!(driver.released, 0);
}

#[test]
fn init_failure_only_releases_after_quiescence() {
    for fail_stop in [false, true] {
        let mut leases = Leases::<2>::new();
        let mut driver = Driver {
            fail_init: true,
            fail_stop,
            ..Driver::default()
        };
        let result = leases.acquire_composite(&CATALOG, 1, &[DMA0, PIO0], &mut driver);
        if fail_stop {
            assert_eq!(result, Err(BUSY));
            assert_eq!(driver.released, 0);
            assert_eq!(
                leases.power_constraints(),
                bits(&[Constraint::Dma, Constraint::Pio, Constraint::Uncertain])
            );
        } else {
            assert_eq!(result, Err(IO));
            assert_eq!(driver.released, 2);
            assert_eq!(leases.power_constraints(), Constraints::default());
        }
    }
}

struct ZeroClock;

impl Clock for ZeroClock {
    fn now_us(&mut self) -> u32 {
        0
    }
}

#[test]
fn actual_arbiter_window_denies_idle_even_if_retention_is_claimed() {
    let gate = Core1Gate::new();
    let mut arbiter = Arbiter::<1>::new(
        Board {
            core1_pause_in_sram: false,
            core1_deadline_us: 10,
        },
        &gate,
    );
    arbiter.identify(
        1,
        &[Part {
            jedec: 1,
            bytes: 8192,
            timing: Timing {
                program_us: 100,
                erase_us: 1000,
            },
        }],
    );
    let id = arbiter
        .register(Client {
            name: "fixture",
            start: 4096,
            end: 8192,
        })
        .unwrap();
    arbiter.set_policy(Policy::Maintenance);
    for (kind, len) in [(WindowKind::Program, 256), (WindowKind::Erase, 4096)] {
        let mut state = ready_to_wait();
        assert!(state.prepare(None).is_ok());
        arbiter.begin(id, kind, &mut ZeroClock).unwrap();
        arbiter.check_active(kind, 4096, len).unwrap();
        assert!(arbiter.is_active());
        state.required.insert(Constraint::FlashWindow);
        state.retained_in_idle = state.required;
        assert_eq!(state.prepare(None), Err(Refusal::Busy(state.required)));
        arbiter.end();
        assert!(!arbiter.is_active());
        state.required = Constraints::default();
        assert!(state.prepare(None).is_ok());
    }
}

#[test]
fn held_extent_keeps_its_flash_constraint_until_recovery() {
    let mut extents = crate::xip::Leases::new();
    let old = extents.acquire_mapped(0, 4096).unwrap();
    extents.release(0, old).unwrap();
    let current = extents.acquire_mapped(0, 4096).unwrap();
    assert!(extents.release(0, old).is_err());
    assert_eq!(extents.inventory(), (4096, 1, 0));
    let mut state = ready_to_wait();
    state.required.insert(Constraint::XipExtent);
    assert_eq!(state.prepare(None), Err(Refusal::Busy(state.required)));
    state.retained_in_idle = state.required;
    assert!(state.prepare(None).is_ok());
    extents.hold(0, current).unwrap();
    assert!(extents.release(0, current).is_err());
    assert_eq!(extents.inventory(), (0, 1, 1));
    state.required.insert(Constraint::Uncertain);
    assert_eq!(
        state.prepare(None),
        Err(Refusal::Busy(bits(&[Constraint::Uncertain])))
    );
}

#[test]
fn an_event_at_each_side_of_wait_entry_is_not_lost() {
    // Exhaust the wake placements relative to prepare, alarm programming,
    // recheck and WFE. This latch models SEV plus the executor's ready queue.
    for wake_at in 0..=4 {
        let mut state = ready_to_wait();
        state.deadline = Some(50);
        let mut latched = false;
        let mut waiting = false;
        for stage in 0..=4 {
            if stage == wake_at {
                latched = true;
                waiting = false;
                state.wake_pending = true;
            }
            match stage {
                0 => {
                    if state.prepare(None) == Err(Refusal::Ready) {
                        break;
                    }
                }
                2 => {
                    if (IdlePlan { alarm: Some(46) }).recheck(state) == Err(Refusal::Ready) {
                        break;
                    }
                }
                3 => waiting = !latched,
                _ => {}
            }
        }
        assert!(
            latched && state.wake_pending && !waiting,
            "wake position {wake_at}"
        );
    }
}
