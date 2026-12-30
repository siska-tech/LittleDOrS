//! Core-side state for the M1 virtual Sensor endpoint.
use crate::{
    io_timer::Tickets,
    lifecycle::{Lifecycle, Session, State},
};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, NOT_FOUND, UNSUPPORTED, device as wire};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    Absent,
    Ready,
    Fault,
}

#[derive(Clone, Copy)]
enum Request {
    Pending(u32),
    Complete(u32, Result<u32, i32>),
    Cancelled(u32),
}

pub struct Sensor {
    detection: Detection,
    lifecycle: Lifecycle,
    tickets: Tickets,
    request: Option<Request>,
}

impl Default for Sensor {
    fn default() -> Self {
        Self::new()
    }
}

impl Sensor {
    pub const fn new() -> Self {
        Self {
            detection: Detection::Absent,
            lifecycle: Lifecycle::new(),
            tickets: Tickets::new(),
            request: None,
        }
    }

    pub fn can_detect(&self) -> bool {
        matches!(self.lifecycle.state(), State::Unloaded | State::Quiescent)
    }

    pub fn stopping(&self) -> bool {
        matches!(self.lifecycle.state(), State::Stopping(_))
    }

    pub fn detect(&mut self, detection: Detection) {
        if self.can_detect() {
            self.detection = detection;
        }
    }

    pub fn dispatch(&mut self, owner: u32, input: &[u8; 16]) -> Result<[u32; 6], i32> {
        if input[..2] != [1, 0] {
            return Err(UNSUPPORTED);
        }
        if owner == 0 || input[3] != 0 {
            return Err(INVALID);
        }
        let [id, generation, argument] = core::array::from_fn(|index| {
            let offset = 4 + index * 4;
            u32::from_le_bytes(input[offset..offset + 4].try_into().unwrap())
        });
        let op = input[2];
        if op > wire::RELEASE {
            return Err(UNSUPPORTED);
        }
        if op == wire::ENUMERATE {
            if id != 0 || generation != 0 {
                return Err(INVALID);
            }
            if argument != 0 {
                return Err(NOT_FOUND);
            }
        } else if id != wire::VIRTUAL_SENSOR {
            return Err(NOT_FOUND);
        }
        if self.detection == Detection::Absent {
            return Err(NOT_FOUND);
        }

        let mut reply = [0; 6];
        let state = self.lifecycle.state();
        if matches!(op, wire::ENUMERATE | wire::DESCRIBE) {
            if generation != 0 || argument != 0 {
                return Err(INVALID);
            }
            let status = match state {
                State::Stopping(_) => wire::STOPPING,
                State::Quarantined(_) => wire::QUARANTINED,
                _ if self.detection == Detection::Fault => wire::FAULT,
                State::Running(_) | State::Initializing(_) => wire::OWNED,
                _ => wire::READY,
            };
            return Ok([
                wire::VIRTUAL_SENSOR,
                wire::SENSOR,
                1,
                wire::SAMPLE,
                status,
                1,
            ]);
        }
        if op == wire::ACQUIRE {
            if generation != 0 || argument != 0 {
                return Err(INVALID);
            }
            if self.detection == Detection::Fault || matches!(state, State::Quarantined(_)) {
                return Err(IO);
            }
            let session = self.lifecycle.begin(owner)?;
            self.lifecycle.ready(session);
            reply[0] = session.generation;
            return Ok(reply);
        }

        let session = Session { owner, generation };
        if state != State::Running(session) {
            return Err(INVALID);
        }
        match op {
            wire::SUBMIT => {
                if argument != wire::SAMPLE {
                    return Err(UNSUPPORTED);
                }
                if self.detection == Detection::Fault {
                    return Err(IO);
                }
                if self.request.is_some() {
                    return Err(BUSY);
                }
                let ticket = self.tickets.allocate().ok_or(NO_RESOURCE)?;
                self.request = Some(Request::Pending(ticket));
                reply[0] = ticket;
            }
            wire::POLL => match self.request {
                Some(Request::Pending(ticket)) if ticket == argument => return Err(BUSY),
                Some(Request::Complete(ticket, result)) if ticket == argument => {
                    self.request = None;
                    reply[1] = result?;
                }
                Some(Request::Cancelled(ticket)) if ticket == argument => {
                    self.request = None;
                    reply[0] = wire::CANCELLED;
                }
                _ => return Err(INVALID),
            },
            wire::CANCEL => match self.request {
                Some(Request::Pending(ticket)) if ticket == argument => {
                    self.request = Some(Request::Cancelled(ticket));
                }
                Some(Request::Complete(ticket, _)) if ticket == argument => return Err(BUSY),
                Some(Request::Cancelled(ticket)) if ticket == argument => {}
                _ => return Err(INVALID),
            },
            wire::RELEASE if argument == 0 => {
                self.lifecycle.stop(session);
            }
            _ => return Err(INVALID),
        }
        Ok(reply)
    }

    pub fn pending(&self) -> bool {
        matches!(self.lifecycle.state(), State::Running(_))
            && matches!(self.request, Some(Request::Pending(_)))
    }

    pub fn complete(&mut self, result: Result<u32, i32>) {
        if let (State::Running(_), Some(Request::Pending(ticket))) =
            (self.lifecycle.state(), self.request)
        {
            self.request = Some(Request::Complete(ticket, result));
            if result.is_err() {
                self.detection = Detection::Fault;
            }
        }
    }

    pub fn retire(&mut self, owner: u32) {
        if let State::Running(session) = self.lifecycle.state()
            && session.owner == owner
        {
            self.lifecycle.stop(session);
        }
    }

    pub fn acknowledge_stop(&mut self, quiet: bool) {
        if let State::Stopping(session) = self.lifecycle.state() {
            self.lifecycle.stopped(session, quiet);
            if quiet {
                self.request = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_holds_the_same_owner_generation_and_pending_ticket() {
        let mut sensor = Sensor::new();
        sensor.detect(Detection::Ready);
        let owner = 7;
        let id = wire::VIRTUAL_SENSOR;
        let generation = sensor
            .dispatch(owner, &wire::request(wire::ACQUIRE, id, 0, 0))
            .unwrap()[0];
        let ticket = sensor
            .dispatch(
                owner,
                &wire::request(wire::SUBMIT, id, generation, wire::SAMPLE),
            )
            .unwrap()[0];
        sensor.retire(owner);
        sensor.acknowledge_stop(false);
        assert_eq!(
            sensor.lifecycle.state(),
            State::Quarantined(Session { owner, generation })
        );
        assert!(matches!(sensor.request, Some(Request::Pending(held)) if held == ticket));
        sensor.acknowledge_stop(true);
        assert!(matches!(sensor.request, Some(Request::Pending(held)) if held == ticket));
    }
}
