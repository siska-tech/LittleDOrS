//! Exclusive ownership of one removable FAT medium.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Owner {
    Vfs,
    Msc,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    NotReady,
    VfsOwned,
    ToMsc,
    MscOwned,
    ToVfs,
    Quarantined,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Busy,
    NotReady,
    Stale,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lease {
    owner: Owner,
    generation: u32,
    serial: u32,
}

pub struct Ownership {
    state: State,
    generation: u32,
    serial: u32,
    pending: Option<Lease>,
    host_synced: bool,
}

impl Ownership {
    pub const fn new() -> Self {
        Self {
            state: State::NotReady,
            generation: 0,
            serial: 0,
            pending: None,
            host_synced: false,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn vfs_ready(&self) -> bool {
        self.state == State::VfsOwned
    }

    pub fn msc_ready(&self) -> bool {
        self.state == State::MscOwned
    }

    pub fn admits(&self, owner: Owner) -> bool {
        match owner {
            Owner::Vfs => self.vfs_ready(),
            Owner::Msc => self.msc_ready(),
        }
    }

    pub fn acquire(&mut self, owner: Owner) -> Result<Lease, Error> {
        if !self.admits(owner) {
            return Err(Error::NotReady);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        self.serial = self.serial.checked_add(1).ok_or(Error::NotReady)?;
        let lease = Lease {
            owner,
            generation: self.generation,
            serial: self.serial,
        };
        self.pending = Some(lease);
        Ok(lease)
    }

    pub fn active(&self, lease: Lease) -> bool {
        self.pending == Some(lease)
    }

    pub fn release(&mut self, lease: Lease) -> Result<(), Error> {
        if !self.active(lease) {
            return Err(Error::Stale);
        }
        self.pending = None;
        Ok(())
    }

    pub fn drained(&self) -> bool {
        self.pending.is_none()
    }

    pub fn request_export(&mut self) -> Result<(), Error> {
        if !self.vfs_ready() {
            return Err(Error::Busy);
        }
        self.state = State::ToMsc;
        self.host_synced = false;
        Ok(())
    }

    pub fn host_write(&mut self, lease: Lease) -> Result<(), Error> {
        self.check_msc(lease)?;
        self.host_synced = false;
        Ok(())
    }

    /// Call only after SYNCHRONIZE CACHE has completed against the medium.
    pub fn host_synchronized(&mut self, lease: Lease) -> Result<(), Error> {
        self.check_msc(lease)?;
        self.host_synced = true;
        Ok(())
    }

    pub fn host_eject(&mut self, lease: Lease) -> Result<(), Error> {
        self.check_msc(lease)?;
        if !self.host_synced {
            return Err(Error::NotReady);
        }
        self.state = State::ToVfs;
        Ok(())
    }

    /// The caller has finished the detach, synchronization and resource
    /// checks for export. A live operation always prevents publication.
    pub fn exported(&mut self) -> Result<(), Error> {
        self.publish(State::ToMsc, State::MscOwned)
    }

    /// The caller has verified the medium and successfully mounted it.
    pub fn mounted(&mut self) -> Result<(), Error> {
        match self.state {
            State::NotReady => self.publish(State::NotReady, State::VfsOwned),
            _ => self.publish(State::ToVfs, State::VfsOwned),
        }
    }

    pub fn disconnect(&mut self) {
        if matches!(self.state, State::ToMsc | State::MscOwned | State::ToVfs) {
            self.quarantine();
        }
    }

    pub fn removed(&mut self) {
        self.disconnect();
        if self.state != State::Quarantined {
            self.invalidate(State::NotReady);
        }
    }

    pub fn quarantine(&mut self) {
        self.invalidate(State::Quarantined);
    }

    fn invalidate(&mut self, state: State) {
        self.state = state;
        self.pending = None;
        self.host_synced = false;
    }

    fn check_msc(&self, lease: Lease) -> Result<(), Error> {
        if !self.msc_ready() || lease.owner != Owner::Msc || !self.active(lease) {
            return Err(Error::Stale);
        }
        Ok(())
    }

    fn publish(&mut self, from: State, to: State) -> Result<(), Error> {
        if self.state != from || !self.drained() {
            return Err(Error::Busy);
        }
        let Some(next) = self.generation.checked_add(1) else {
            self.quarantine();
            return Err(Error::NotReady);
        };
        self.generation = next;
        self.serial = 0;
        self.state = to;
        Ok(())
    }
}

impl Default for Ownership {
    fn default() -> Self {
        Self::new()
    }
}
