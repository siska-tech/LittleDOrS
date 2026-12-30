//! Network Device Contract v1 (M1 draft): the part common to every provider.

/// Contract version carried by DISCOVER/QUERY in a future ABI proposal.
pub const VERSION: [u8; 2] = [1, 0];

/// Errors. Values below -63 are a proposal; existing SDK codes keep their meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unsupported,
    /// Fixed-capacity queue, credit or modem command slot is in use.
    WouldBlock,
    NoResource,
    Io,
    NotFound,
    Timeout,
    Cancelled,
    /// Owner, generation, interface epoch or handle serial does not match.
    Stale,
    Stopping,
    Quarantined,
    LinkDown,
    /// Peer sent bytes that violate the framing or length contract.
    Protocol,
    Overflow,
    /// Firmware asset missing, corrupt or for another chip/driver.
    Firmware,
    Closed,
}

impl Error {
    pub const fn code(self) -> i32 {
        match self {
            Self::Invalid => -1,
            Self::Unsupported => -2,
            Self::WouldBlock => -3,
            Self::NoResource => -4,
            Self::Io => -6,
            Self::NotFound => -7,
            Self::Timeout => -64,
            Self::Cancelled => -65,
            Self::Stale => -66,
            Self::Stopping => -67,
            Self::Quarantined => -68,
            Self::LinkDown => -69,
            Self::Protocol => -70,
            Self::Overflow => -71,
            Self::Firmware => -72,
            Self::Closed => -73,
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// Core-issued owner and monotonically increasing generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Session {
    pub owner: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Unloaded,
    Initializing,
    Running,
    Stopping,
    Quiescent,
    Quarantined,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Down,
    Up,
}

/// Absolute deadline on the Core monotonic clock, in microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Deadline(pub u64);

impl Deadline {
    pub fn after(now: u64, us: u64) -> Self {
        Self(now.saturating_add(us))
    }

    pub fn expired(self, now: u64) -> bool {
        now >= self.0
    }
}

/// Completion handle. A ticket from an older interface epoch is stale even
/// when its slot and serial are reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub epoch: u32,
    pub slot: u8,
    pub serial: u16,
}

/// Provider-side lifecycle. The Core keeps its own `lifecycle::Lifecycle`
/// and lease table; this copy lets the provider reject stale callers without
/// trusting anything but the session the Core handed over.
pub struct Lifecycle {
    phase: Phase,
    session: Option<Session>,
    epoch: u32,
}

impl Lifecycle {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Unloaded,
            session: None,
            epoch: 0,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn session(&self) -> Option<Session> {
        self.session
    }

    /// Interface epoch: advances on START, link loss, reset and STOP.
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    pub fn begin(&mut self, session: Session) -> Result<()> {
        if !matches!(self.phase, Phase::Unloaded | Phase::Quiescent) {
            return Err(if self.phase == Phase::Quarantined {
                Error::Quarantined
            } else {
                Error::WouldBlock
            });
        }
        if self
            .session
            .is_some_and(|old| old.generation >= session.generation)
        {
            return Err(Error::Stale);
        }
        self.session = Some(session);
        self.phase = Phase::Initializing;
        self.advance_epoch();
        Ok(())
    }

    pub fn ready(&mut self, session: Session) -> Result<()> {
        self.check(session)?;
        if self.phase != Phase::Initializing {
            return Err(Error::Invalid);
        }
        self.phase = Phase::Running;
        Ok(())
    }

    fn check(&self, session: Session) -> Result<()> {
        if self.session != Some(session) {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Admission for every request. A new request during STOP is refused
    /// with `Stopping`; a request from another owner or generation is stale.
    pub fn admit(&self, session: Session) -> Result<()> {
        self.check(session)?;
        match self.phase {
            Phase::Running => Ok(()),
            Phase::Initializing => Err(Error::WouldBlock),
            Phase::Stopping => Err(Error::Stopping),
            Phase::Quarantined => Err(Error::Quarantined),
            _ => Err(Error::Stale),
        }
    }

    pub fn stop(&mut self, session: Session) -> Result<()> {
        self.check(session)?;
        if !matches!(self.phase, Phase::Initializing | Phase::Running) {
            return Err(Error::Invalid);
        }
        self.phase = Phase::Stopping;
        self.advance_epoch();
        Ok(())
    }

    pub fn stopped(&mut self, session: Session, quiet: bool) -> Result<()> {
        self.check(session)?;
        if self.phase != Phase::Stopping {
            return Err(Error::Invalid);
        }
        self.phase = if quiet {
            Phase::Quiescent
        } else {
            Phase::Quarantined
        };
        Ok(())
    }

    pub fn advance_epoch(&mut self) -> u32 {
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.epoch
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
    fn stale_and_stopping_are_distinct() {
        let mut life = Lifecycle::new();
        let a = Session { owner: 3, generation: 1 };
        life.begin(a).unwrap();
        assert_eq!(life.admit(a), Err(Error::WouldBlock));
        life.ready(a).unwrap();
        assert_eq!(life.admit(a), Ok(()));
        let other = Session { owner: 4, generation: 1 };
        assert_eq!(life.admit(other), Err(Error::Stale));
        life.stop(a).unwrap();
        assert_eq!(life.admit(a), Err(Error::Stopping));
        life.stopped(a, true).unwrap();
        assert_eq!(life.begin(a), Err(Error::Stale));
        let b = Session { owner: 3, generation: 2 };
        life.begin(b).unwrap();
        life.ready(b).unwrap();
        assert_eq!(life.admit(a), Err(Error::Stale));
        life.stop(b).unwrap();
        life.stopped(b, false).unwrap();
        assert_eq!(
            life.begin(Session { owner: 3, generation: 3 }),
            Err(Error::Quarantined)
        );
    }
}
