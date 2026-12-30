//! Deadline decision for a polled peripheral.
//!
//! An interrupt may run between reading the status and reading the clock, and
//! last longer than the deadline. The status is then older than the clock, so
//! it cannot prove a timeout: only a look taken after the expiry can.

use littledors_sdk::{BUSY, IO};

/// For a peripheral just seen not ready: BUSY before the deadline, IO only if
/// it is still not ready when looked at after the deadline, else 0.
#[inline(always)]
pub fn not_ready(expired: impl FnOnce() -> bool, ready: impl FnOnce() -> bool) -> i32 {
    if !expired() {
        BUSY
    } else if ready() {
        0
    } else {
        IO
    }
}

/// An idle full-duplex port with equal TX and RX FIFOs.
pub trait Fifo {
    const DEPTH: usize;
    /// A received byte is waiting.
    fn ready(&self) -> bool;
    fn pop(&mut self) -> u8;
    /// Queues one 0xff. Never called with `DEPTH` bytes outstanding.
    fn push(&mut self);
    fn now_us(&self) -> u64;
}

/// Clocks in `out` with up to `DEPTH` bytes outstanding. Those always fit the
/// RX FIFO, so a delay of any length pauses the clock and loses nothing.
/// False: no byte arrived within `stall_us` of the last one, as seen by a look
/// taken after the expiry. The port then still holds outstanding bytes.
#[inline(always)]
pub fn receive(port: &mut impl Fifo, out: &mut [u8], stall_us: u64) -> bool {
    let mut unsent = out.len();
    for _ in 0..unsent.min(depth_of(port)) {
        port.push();
        unsent -= 1;
    }
    for byte in out {
        if !port.ready() {
            let deadline = port.now_us() + stall_us;
            while !port.ready() {
                if port.now_us() >= deadline && !port.ready() {
                    return false;
                }
            }
        }
        *byte = port.pop();
        if unsent != 0 {
            port.push();
            unsent -= 1;
        }
    }
    true
}

#[inline(always)]
fn depth_of<F: Fifo>(_: &F) -> usize {
    F::DEPTH
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::cell::Cell;
    use std::{cell::RefCell, collections::VecDeque, vec, vec::Vec};

    const BYTE_US: u64 = 1;
    const DEADLINE_US: u64 = 100;

    /// One exchange loop with an interrupt of `irq` µs before register or
    /// clock access number `at`. Every access itself takes a time step.
    fn exchange(done_at: u64, irq: u64, at: u32) -> (i32, u32) {
        let (now, step) = (Cell::new(0), Cell::new(0));
        let access = || {
            if step.get() == at {
                now.set(now.get() + irq);
            }
            step.set(step.get() + 1);
            now.set(now.get() + 1);
            now.get()
        };
        for polls in 1.. {
            let ready = || access() > done_at;
            let status = if ready() {
                0
            } else {
                not_ready(|| access() >= DEADLINE_US, ready)
            };
            if status != BUSY {
                return (status, polls);
            }
            assert!(polls < 1000, "unbounded wait");
        }
        unreachable!()
    }

    #[test]
    fn an_interrupt_at_any_point_never_fails_a_finished_byte() {
        for irq in [0, 99, 100, 248, 5000] {
            for done_at in 0..8 * BYTE_US {
                for at in 0..20 {
                    assert_eq!(
                        exchange(done_at, irq, at).0,
                        0,
                        "irq {irq} us before access {at}, done at {done_at}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_dead_peripheral_still_times_out() {
        for at in 0..200 {
            let (status, polls) = exchange(u64::MAX, 248, at);
            assert_eq!(status, IO);
            assert!(polls <= DEADLINE_US as u32);
        }
    }

    /// PL022 as the driver sees it: one byte takes `BYTE` time steps.
    struct Port {
        now: Cell<u64>,
        step: Cell<u32>,
        irq: (u32, u64),
        dead_after: usize,
        queued: Cell<usize>,
        busy_until: Cell<u64>,
        rx: RefCell<VecDeque<u8>>,
        next: Cell<u8>,
        clocked: Cell<usize>,
    }

    const BYTE: u64 = 3;

    impl Port {
        fn new(irq: (u32, u64), dead_after: usize) -> Self {
            Self {
                now: Cell::new(0),
                step: Cell::new(0),
                irq,
                dead_after,
                queued: Cell::new(0),
                busy_until: Cell::new(0),
                rx: Default::default(),
                next: Cell::new(0),
                clocked: Cell::new(0),
            }
        }

        fn access(&self) {
            let extra = if self.step.get() == self.irq.0 {
                self.irq.1
            } else {
                0
            };
            self.step.set(self.step.get() + 1);
            self.now.set(self.now.get() + 1 + extra);
            while self.queued.get() > 0
                && self.busy_until.get() + BYTE <= self.now.get()
                && self.clocked.get() < self.dead_after
            {
                self.busy_until.set(self.busy_until.get() + BYTE);
                self.queued.set(self.queued.get() - 1);
                self.clocked.set(self.clocked.get() + 1);
                let byte = self.next.get();
                self.next.set(byte.wrapping_mul(5).wrapping_add(1));
                let mut rx = self.rx.borrow_mut();
                assert!(rx.len() < Self::DEPTH, "RX overrun");
                rx.push_back(byte);
            }
        }
    }

    impl Fifo for Port {
        const DEPTH: usize = 8;

        fn ready(&self) -> bool {
            self.access();
            !self.rx.borrow().is_empty()
        }

        fn pop(&mut self) -> u8 {
            self.access();
            self.rx.get_mut().pop_front().expect("pop of an empty FIFO")
        }

        fn push(&mut self) {
            self.access();
            assert!(self.queued.get() < Self::DEPTH, "TX overflow");
            if self.queued.get() == 0 {
                self.busy_until
                    .set(self.busy_until.get().max(self.now.get()));
            }
            self.queued.set(self.queued.get() + 1);
        }

        fn now_us(&self) -> u64 {
            self.access();
            self.now.get()
        }
    }

    #[test]
    fn a_burst_is_complete_and_in_order_with_an_interrupt_at_any_point() {
        for len in [0, 1, 7, 8, 9, 16, 512] {
            let mut want: Vec<u8> = vec![0; len];
            (0..len).fold(0u8, |byte, at| {
                want[at] = byte;
                byte.wrapping_mul(5).wrapping_add(1)
            });
            for irq in [0, 99, 248, 5000] {
                for at in 0..if len == 512 { 2600 } else { 90 } {
                    let mut port = Port::new((at, irq), usize::MAX);
                    let mut out = vec![0; len];
                    assert!(
                        receive(&mut port, &mut out, DEADLINE_US),
                        "len {len} irq {irq} at {at}"
                    );
                    assert_eq!(out, want);
                    // Nothing is left behind for the next transfer.
                    assert_eq!((port.queued.get(), port.clocked.get()), (0, len));
                }
            }
        }
    }

    #[test]
    fn a_burst_that_stops_ends_within_the_stall_limit() {
        for dead_after in [0, 1, 8, 100, 511] {
            let mut port = Port::new((u32::MAX, 0), dead_after);
            assert!(!receive(&mut port, &mut [0; 512], DEADLINE_US));
            let clocked = dead_after as u64 * BYTE;
            assert!(port.now.get() < clocked + 512 * 3 + DEADLINE_US + 20);
        }
    }
}
