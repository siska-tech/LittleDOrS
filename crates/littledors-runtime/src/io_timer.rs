//! Cooperative one-shot deadlines with no module pointers or IRQ callbacks.

use crate::io_map::TIMER_COUNT;
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, io};

#[derive(Clone, Copy)]
struct Request {
    lease: (u32, u32),
    ticket: u32,
    deadline: u64,
}

pub struct Timers {
    requests: [Option<Request>; TIMER_COUNT],
    tickets: Tickets,
}

impl Timers {
    pub const fn new() -> Self {
        Self {
            requests: [None; TIMER_COUNT],
            tickets: Tickets::new(),
        }
    }

    pub fn dispatch(
        &mut self,
        index: usize,
        lease: (u32, u32),
        operation: u32,
        value: u32,
        now: u64,
        output: &mut [u8],
    ) -> i32 {
        let Some(slot) = self.requests.get_mut(index) else {
            return INVALID;
        };
        match (operation, output) {
            (io::TIMER_SUBMIT, [a, b, c, d]) => {
                if slot.is_some() {
                    return BUSY;
                }
                let (Some(deadline), Some(ticket)) =
                    (now.checked_add(u64::from(value)), self.tickets.allocate())
                else {
                    return NO_RESOURCE;
                };
                *slot = Some(Request {
                    lease,
                    ticket,
                    deadline,
                });
                [*a, *b, *c, *d] = ticket.to_le_bytes();
                0
            }
            (io::TIMER_POLL | io::TIMER_CANCEL, []) => {
                let Some(request) =
                    slot.filter(|request| request.lease == lease && request.ticket == value)
                else {
                    return INVALID;
                };
                if operation == io::TIMER_POLL && now < request.deadline {
                    return BUSY;
                }
                *slot = None;
                0
            }
            _ => INVALID,
        }
    }

    pub fn release(&mut self, owner: u32, token: u32) {
        for slot in &mut self.requests {
            if slot.is_some_and(|request| request.lease == (owner, token)) {
                *slot = None;
            }
        }
    }

    pub fn retire(&mut self, owner: u32) {
        for slot in &mut self.requests {
            if slot.is_some_and(|request| request.lease.0 == owner) {
                *slot = None;
            }
        }
    }

    pub fn clear(&mut self) {
        self.requests.fill(None);
    }
}

/// A ticket stream never wraps, including after cancellation.
#[derive(Default)]
pub struct Tickets(u32);

impl Tickets {
    pub const fn new() -> Self {
        Self(0)
    }

    pub fn allocate(&mut self) -> Option<u32> {
        self.0 = self.0.checked_add(1)?;
        Some(self.0)
    }
}

impl Default for Timers {
    fn default() -> Self {
        Self::new()
    }
}
