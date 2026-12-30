//! Handle-only extended memory. The supervisor supplies the current owner.
//! A manager belongs to one service lifetime and must survive backend stops.

mod dispatch;

use crate::{
    Error,
    arena::{Accounting, Allocation, Arena},
};
use littledors_sdk::extended_memory as wire;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Fast,
    Extended,
    Xip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fault {
    /// Exact completed prefix. Bytes after the prefix remain unchanged if quiet.
    pub completed: usize,
    /// True only after the device can no longer access the submitted range.
    pub quiet: bool,
}

impl Fault {
    fn bounded(self, submitted: usize) -> Self {
        if self.completed > submitted {
            Self {
                completed: 0,
                quiet: false,
            }
        } else {
            self
        }
    }
}

pub trait Backend {
    /// Probe and initialize the device, returning the detected capacity.
    fn start(&mut self) -> Result<u32, Fault>;
    /// Return true only after all outstanding access has ceased.
    fn stop(&mut self) -> bool;
    /// Err reports the completed prefix and Ok completes the entire request
    /// with no residual device activity. Read initializes the reported prefix.
    /// Implementations must never retain the caller's SRAM slice after return,
    /// even when peripheral activity inside the external range is uncertain.
    fn read(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault>;
    fn write(&mut self, offset: u32, input: &[u8]) -> Result<(), Fault>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Unavailable,
    Invalid,
    NoMemory,
    Transfer(Fault),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handle {
    owner: u32,
    allocation: Allocation,
    bytes: u32,
}

impl Handle {
    pub fn token(self) -> u32 {
        self.allocation.generation()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Info {
    pub kind: Kind,
    pub capabilities: u32,
    pub capacity: u32,
    pub accounting: Accounting,
}

pub const STAGING_BYTES: usize = 64;

pub struct ExtendedMemory<B, const N: usize> {
    backend: B,
    arena: Arena<N>,
    owners: [Option<Handle>; N],
    capacity: u32,
    online: bool,
    restart_allowed: bool,
}

impl<B: Backend, const N: usize> ExtendedMemory<B, N> {
    pub fn new(backend: B, capacity: u32) -> Result<Self, Failure> {
        if capacity == 0 || !capacity.is_multiple_of(8) {
            return Err(Failure::Invalid);
        }
        Ok(Self {
            backend,
            arena: Arena::offsets(capacity),
            owners: [None; N],
            capacity,
            online: false,
            restart_allowed: true,
        })
    }

    pub fn start(&mut self) -> Result<(), Failure> {
        if self.online || !self.restart_allowed {
            return Err(Failure::Unavailable);
        }
        match self.backend.start() {
            Ok(capacity) if capacity == self.capacity => {
                self.online = true;
                Ok(())
            }
            result => {
                self.restart_allowed = self.backend.stop();
                Err(match result {
                    Ok(_) => Failure::Unavailable,
                    Err(fault) => Failure::Transfer(fault),
                })
            }
        }
    }

    pub fn stop(&mut self) -> bool {
        if !self.online {
            return self.restart_allowed;
        }
        self.online = false;
        let quiet = self.backend.stop();
        self.restart_allowed = quiet;
        for index in 0..N {
            if let Some(handle) = self.owners[index] {
                self.retire(handle, quiet);
            }
        }
        quiet
    }

    /// Requested bytes in live allocations, excluding padding and isolation.
    pub fn used_bytes(&self) -> u32 {
        self.owners
            .iter()
            .flatten()
            .map(|handle| handle.bytes)
            .sum()
    }

    pub fn largest_reservable(&self, accounting: Accounting) -> u32 {
        if self.online {
            self.arena.largest_reservable(accounting.free)
        } else {
            0
        }
    }

    pub fn inventory_span(&self, isolated: bool, index: usize) -> Option<(u32, u32)> {
        self.arena.inventory_span(isolated, index)
    }

    pub fn info(&self) -> Info {
        Info {
            kind: Kind::Extended,
            capabilities: if self.online {
                wire::CAN_READ | wire::CAN_WRITE | wire::VOLATILE
            } else {
                0
            },
            capacity: self.capacity,
            accounting: self.arena.accounting(),
        }
    }

    pub fn allocate(&mut self, owner: u32, bytes: u32, alignment: u32) -> Result<Handle, Failure> {
        if !self.online {
            return Err(Failure::Unavailable);
        }
        if owner == 0 || bytes == 0 || !alignment.is_power_of_two() {
            return Err(Failure::Invalid);
        }
        let rounded = bytes.checked_add(7).ok_or(Failure::NoMemory)? & !7;
        let index = self
            .owners
            .iter()
            .position(Option::is_none)
            .ok_or(Failure::NoMemory)?;
        let allocation = self
            .arena
            .reserve_aligned(rounded, alignment.max(8))
            .map_err(|error| match error {
                Error::NoMemory => Failure::NoMemory,
                _ => Failure::Invalid,
            })?;
        let handle = Handle {
            owner,
            allocation,
            bytes,
        };
        self.owners[index] = Some(handle);
        // Initialize before publishing the handle.
        if let Err(error) = self.fill(owner, handle.token(), 0, bytes, 0) {
            self.retire(handle, true);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn validate(&self, owner: u32, token: u32) -> Result<Handle, Failure> {
        if !self.online {
            return Err(Failure::Unavailable);
        }
        self.owners
            .iter()
            .flatten()
            .find(|entry| entry.owner == owner && entry.token() == token)
            .copied()
            .ok_or(Failure::Invalid)
    }

    pub fn release(&mut self, owner: u32, token: u32) -> Result<(), Failure> {
        let handle = self.validate(owner, token)?;
        self.retire(handle, true);
        Ok(())
    }

    pub fn retire_owner(&mut self, owner: u32, quiet: bool) {
        for index in 0..N {
            if let Some(handle) = self.owners[index].filter(|handle| handle.owner == owner) {
                self.retire(handle, quiet);
            }
        }
    }

    fn retire(&mut self, handle: Handle, quiet: bool) {
        if let Some(slot) = self.owners.iter_mut().find(|slot| **slot == Some(handle)) {
            *slot = None;
            if quiet {
                self.arena
                    .reclaim(handle.allocation, true, |_| {})
                    .expect("live allocation");
            } else {
                self.arena
                    .quarantine(handle.allocation)
                    .expect("live allocation");
            }
        }
    }

    fn range(
        &self,
        owner: u32,
        token: u32,
        offset: u32,
        len: usize,
    ) -> Result<(Handle, u32), Failure> {
        let handle = self.validate(owner, token)?;
        let len = u32::try_from(len).map_err(|_| Failure::Invalid)?;
        if offset.checked_add(len).is_none_or(|end| end > handle.bytes) {
            return Err(Failure::Invalid);
        }
        Ok((handle, handle.allocation.base() + offset))
    }

    fn transfer(&mut self, handle: Handle, result: Result<(), Fault>) -> Result<(), Failure> {
        result.map_err(|fault| {
            if !fault.quiet {
                self.retire(handle, false);
                self.stop();
            }
            Failure::Transfer(fault)
        })
    }

    pub fn read(
        &mut self,
        owner: u32,
        token: u32,
        offset: u32,
        output: &mut [u8],
    ) -> Result<(), Failure> {
        let (handle, base) = self.range(owner, token, offset, output.len())?;
        if output.is_empty() {
            return Ok(());
        }
        let result = self.backend.read(base, output);
        self.transfer(handle, result.map_err(|fault| fault.bounded(output.len())))
    }

    pub fn write(
        &mut self,
        owner: u32,
        token: u32,
        offset: u32,
        input: &[u8],
    ) -> Result<(), Failure> {
        let (handle, base) = self.range(owner, token, offset, input.len())?;
        if input.is_empty() {
            return Ok(());
        }
        let result = self.backend.write(base, input);
        self.transfer(handle, result.map_err(|fault| fault.bounded(input.len())))
    }

    pub fn fill(
        &mut self,
        owner: u32,
        token: u32,
        offset: u32,
        bytes: u32,
        value: u8,
    ) -> Result<(), Failure> {
        let (handle, base) = self.range(owner, token, offset, bytes as usize)?;
        let staging = [value; STAGING_BYTES];
        let mut completed = 0;
        while completed < bytes as usize {
            let chunk = (bytes as usize - completed).min(staging.len());
            let result = self
                .backend
                .write(base + completed as u32, &staging[..chunk]);
            self.transfer(
                handle,
                result.map_err(|fault| {
                    let fault = fault.bounded(chunk);
                    Fault {
                        completed: completed + fault.completed,
                        quiet: fault.quiet,
                    }
                }),
            )?;
            completed += chunk;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "none"))]
pub mod host {
    use super::{Backend, Fault};

    pub struct VirtualPsram<'a> {
        bytes: &'a mut [u8],
        online: bool,
        remaining: Option<Fault>,
    }

    impl<'a> VirtualPsram<'a> {
        pub fn new(bytes: &'a mut [u8], fault: Option<Fault>) -> Self {
            Self {
                bytes,
                online: false,
                remaining: fault,
            }
        }

        fn transfer(
            &mut self,
            offset: u32,
            len: usize,
            copy: impl FnOnce(&mut [u8]),
        ) -> Result<(), Fault> {
            let start = offset as usize;
            if !self.online
                || start
                    .checked_add(len)
                    .is_none_or(|end| end > self.bytes.len())
            {
                return Err(Fault {
                    completed: 0,
                    quiet: true,
                });
            }
            if let Some(fault) = &mut self.remaining {
                if fault.completed < len {
                    let fault = self.remaining.take().expect("scheduled failure");
                    copy(&mut self.bytes[start..start + fault.completed]);
                    return Err(fault);
                }
                fault.completed -= len;
            }
            copy(&mut self.bytes[start..start + len]);
            Ok(())
        }
    }

    impl Backend for VirtualPsram<'_> {
        fn start(&mut self) -> Result<u32, Fault> {
            let capacity = u32::try_from(self.bytes.len()).map_err(|_| Fault {
                completed: 0,
                quiet: true,
            })?;
            self.online = true;
            Ok(capacity)
        }

        fn stop(&mut self) -> bool {
            self.online = false;
            true
        }

        fn read(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault> {
            self.transfer(offset, output.len(), |bytes| {
                output[..bytes.len()].copy_from_slice(bytes)
            })
        }

        fn write(&mut self, offset: u32, input: &[u8]) -> Result<(), Fault> {
            self.transfer(offset, input.len(), |bytes| {
                bytes.copy_from_slice(&input[..bytes.len()])
            })
        }
    }
}
