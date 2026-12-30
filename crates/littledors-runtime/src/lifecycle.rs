//! Supervisor-side state for a cooperatively stopped worker.

use crate::io_timer::Tickets;
use littledors_sdk::{BUSY, NO_RESOURCE};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Session {
    pub owner: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Unloaded,
    Initializing(Session),
    Running(Session),
    Stopping(Session),
    Quiescent,
    Quarantined(Session),
}

pub struct Lifecycle {
    state: State,
    generations: Tickets,
}

impl Lifecycle {
    pub const fn new() -> Self {
        Self {
            state: State::Unloaded,
            generations: Tickets::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn begin(&mut self, owner: u32) -> Result<Session, i32> {
        if !matches!(self.state, State::Unloaded | State::Quiescent) {
            return Err(BUSY);
        }
        let session = Session {
            owner,
            generation: self.generations.allocate().ok_or(NO_RESOURCE)?,
        };
        self.state = State::Initializing(session);
        Ok(session)
    }

    pub fn ready(&mut self, session: Session) -> bool {
        if self.state != State::Initializing(session) {
            return false;
        }
        self.state = State::Running(session);
        true
    }

    pub fn stop(&mut self, session: Session) -> bool {
        if !matches!(self.state, State::Initializing(active) | State::Running(active) if active == session)
        {
            return false;
        }
        self.state = State::Stopping(session);
        true
    }

    pub fn stopped(&mut self, session: Session, quiet: bool) -> bool {
        if self.state != State::Stopping(session) {
            return false;
        }
        self.state = if quiet {
            State::Quiescent
        } else {
            State::Quarantined(session)
        };
        true
    }
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_during_initialization_requires_ack_and_rejects_stale_sessions() {
        let mut lifecycle = Lifecycle::new();
        let first = lifecycle.begin(7).unwrap();
        assert_eq!(lifecycle.begin(7), Err(BUSY));
        assert!(!lifecycle.stop(Session { owner: 8, ..first }));
        assert!(lifecycle.stop(first));
        assert!(!lifecycle.ready(first));
        assert_eq!(lifecycle.begin(7), Err(BUSY));
        assert!(lifecycle.stopped(first, true));
        let second = lifecycle.begin(7).unwrap();
        assert_ne!(second, first);
        assert!(!lifecycle.stop(first));
        assert!(!lifecycle.stopped(first, true));
        assert!(lifecycle.ready(second));
        assert!(lifecycle.stop(second));
        assert!(lifecycle.stopped(second, false));
        assert_eq!(lifecycle.state(), State::Quarantined(second));
        assert!(!lifecycle.stopped(second, true));
        assert_eq!(lifecycle.begin(7), Err(BUSY));
    }
}
