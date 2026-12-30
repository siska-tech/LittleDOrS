//! Host qualification of Core-owned admission. Firmware keeps its Embassy
//! thread executor and timer driver. There is no module entry or new IPC.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Active,
    Idle,
    LightSleep,
    DeepSleep,
    Off,
}

#[derive(Clone, Copy)]
pub(crate) enum Constraint {
    Dma,
    Pio,
    Audio,
    Display,
    Usb,
    Serial,
    FlashWindow,
    XipExtent,
    Psram,
    Core1,
    Uncertain,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Constraints(u16);

impl Constraints {
    pub(crate) fn insert(&mut self, constraint: Constraint) {
        self.0 |= 1 << constraint as u8;
    }

    fn contains(self, constraint: Constraint) -> bool {
        self.0 & (1 << constraint as u8) != 0
    }
}

/// Trusted inputs sampled by the Core. Deadlines are absolute monotonic
/// times in one timebase. The board supplies a qualified exit margin.
#[derive(Clone, Copy, Default)]
struct Snapshot {
    now: u64,
    deadline: Option<u64>,
    exit_margin: u64,
    ready: bool,
    wake_pending: bool,
    event_wake: bool,
    timer_wake: bool,
    required: Constraints,
    retained_in_idle: Constraints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IdlePlan {
    alarm: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    ActiveRequested,
    Unsupported,
    Ready,
    Busy(Constraints),
    NoWake,
    Deadline,
    Changed,
}

impl Snapshot {
    fn prepare(self, intent: Option<State>) -> Result<IdlePlan, Refusal> {
        match intent.unwrap_or(State::Idle) {
            State::Active => return Err(Refusal::ActiveRequested),
            State::Idle => {}
            State::LightSleep | State::DeepSleep | State::Off => return Err(Refusal::Unsupported),
        }
        if self.ready || self.wake_pending {
            return Err(Refusal::Ready);
        }
        // Neither an active flash window nor uncertain quiescence can be
        // made safe by declaring a clock or wake path retained.
        let mut retained = self.retained_in_idle;
        retained.0 &= !((1 << Constraint::FlashWindow as u8) | (1 << Constraint::Uncertain as u8));
        let missing = Constraints(self.required.0 & !retained.0);
        if missing != Constraints::default() {
            return Err(Refusal::Busy(missing));
        }
        if !self.event_wake || (self.deadline.is_some() && !self.timer_wake) {
            return Err(Refusal::NoWake);
        }
        let alarm = self
            .deadline
            .map(|deadline| {
                deadline
                    .checked_sub(self.exit_margin)
                    .filter(|&time| self.now < time)
                    .ok_or(Refusal::Deadline)
            })
            .transpose()?;
        Ok(IdlePlan { alarm })
    }
}

impl IdlePlan {
    /// Recheck after arming the wake alarm. The executor must preserve an
    /// event signalled between this check and the architectural WFE.
    fn recheck(self, current: Snapshot) -> Result<(), Refusal> {
        if current.prepare(Some(State::Idle))? != self {
            return Err(Refusal::Changed);
        }
        Ok(())
    }
}

mod tests;
