//! Execution quota for an opt-in asynchronous foreground supervisor.

use littledors_sdk::CONTINUE;
use littledors_sdk::foreground::{CANCELLED, SUSPENDED};

pub const ACTIVE_TURN_LIMIT: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Step,
    Wait,
    Retire(i32),
}

#[derive(Default)]
pub struct Supervisor {
    active_turns: u32,
}

impl Supervisor {
    pub fn returned(&mut self, status: i32) -> Action {
        match status {
            SUSPENDED => {
                self.active_turns = 0;
                Action::Wait
            }
            CONTINUE => {
                self.active_turns = self.active_turns.saturating_add(1);
                if self.active_turns >= ACTIVE_TURN_LIMIT {
                    Action::Retire(CANCELLED)
                } else {
                    Action::Step
                }
            }
            status => Action::Retire(status),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspended_events_preserve_foreground_without_spending_active_turns() {
        let mut supervisor = Supervisor::default();
        for _ in 0..2 * ACTIVE_TURN_LIMIT {
            for _ in 1..ACTIVE_TURN_LIMIT {
                assert_eq!(supervisor.returned(CONTINUE), Action::Step);
            }
            assert_eq!(supervisor.returned(SUSPENDED), Action::Wait);
        }
        for _ in 1..ACTIVE_TURN_LIMIT {
            assert_eq!(supervisor.returned(CONTINUE), Action::Step);
        }
        assert_eq!(supervisor.returned(CONTINUE), Action::Retire(CANCELLED));
        assert_eq!(
            supervisor.returned(littledors_sdk::NO_RESOURCE),
            Action::Retire(littledors_sdk::NO_RESOURCE)
        );
    }
}
