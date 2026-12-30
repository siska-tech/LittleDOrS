//! HRI WP-05: a generic command-level SPI/QSPI NOR driver ([`JedecNor`])
//! implementing [`RawNor`] over a minimal bus trait.
//!
//! It issues the common JEDEC single-I/O command set that serial NOR parts
//! (W25Q, GD25Q, MX25L, IS25LP class) share:
//!
//! | Command | Opcode | Use |
//! | --- | --- | --- |
//! | READ | `0x03` + 24-bit address | [`ReadDevice::read`] |
//! | WRITE ENABLE | `0x06` | before every program and erase |
//! | PAGE PROGRAM | `0x02` + address + ≤ 256 bytes | `start_program` |
//! | SECTOR ERASE (4 KiB) | `0x20` + address | `start_erase` |
//! | READ STATUS 1 | `0x05` → SR1 (bit 0 WIP) | `busy` |
//! | ERASE SUSPEND / RESUME | `0x75` / `0x7A` (part-specific) | `suspend_erase` / `resume_erase` |
//!
//! Part differences (suspend opcodes, suspend support) are [`JedecConfig`]
//! fields; 4-byte addressing and quad reads are not covered (a 16 MiB
//! limit, checked). Timeouts belong to the
//! bus or the arbiter; this driver only reports WIP.
//!
//! **This driver never claims program history**:
//! `has_complete_c_v2_11_3_history` is `false`, so the adapter keeps the
//! session history (WP-01). With XIP-mapped flash an integration usually
//! reads through the XIP window instead of `0x03`: it overrides the read
//! path by wrapping the bus (`NorBus::read_mapped`).
//!
//! Model status: exercised against a simulated part only (`tests/jedec.rs`).
//! No physical part was driven (HW-01).

use crate::flash::RawNor;
use littlecore_littlefs_core::streaming::{Geometry, ReadDevice};

/// One chip-select-framed transaction: `command` (opcode and address)
/// is sent, then `write` is sent or `read` is filled. At most one of
/// `write` / `read` is non-empty.
pub trait NorBus {
    type Error;
    fn transfer(
        &mut self,
        command: &[u8],
        write: &[u8],
        read: &mut [u8],
    ) -> Result<(), Self::Error>;
    /// A memory-mapped (XIP) read, if the integration has one. `None` makes
    /// the driver use the `0x03` READ command.
    fn read_mapped(
        &mut self,
        _address: u32,
        _output: &mut [u8],
    ) -> Option<Result<(), Self::Error>> {
        None
    }
}

/// Part-specific command details.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JedecConfig {
    pub block_count: u32,
    /// Erase suspend opcode, or `None` if the part cannot suspend (the
    /// adapter then asks the arbiter for a blocking-erase window).
    pub suspend: Option<u8>,
    pub resume: u8,
}

impl JedecConfig {
    /// W25Q-class defaults (4 KiB sectors, suspend `0x75`, resume `0x7A`).
    pub const fn w25q(block_count: u32) -> Self {
        Self {
            block_count,
            suspend: Some(0x75),
            resume: 0x7a,
        }
    }
}

const BLOCK: u32 = 4096;
const PAGE: usize = 256;

/// Driver errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JedecError<E> {
    Bus(E),
    /// Address outside the configured part.
    Range,
    /// Suspend asked of a part configured without it.
    Unsupported,
}

pub struct JedecNor<B> {
    bus: B,
    config: JedecConfig,
}

impl<B: NorBus> JedecNor<B> {
    pub const fn new(bus: B, config: JedecConfig) -> Self {
        Self { bus, config }
    }

    pub fn into_bus(self) -> B {
        self.bus
    }

    fn address(
        &self,
        block: u32,
        offset: u32,
        len: usize,
    ) -> Result<[u8; 3], JedecError<B::Error>> {
        if block >= self.config.block_count || offset as usize + len > BLOCK as usize {
            return Err(JedecError::Range);
        }
        let address = block * BLOCK + offset;
        if address > 0xff_ffff {
            return Err(JedecError::Range); // 4-byte addressing not configured
        }
        Ok([(address >> 16) as u8, (address >> 8) as u8, address as u8])
    }

    fn simple(&mut self, opcode: u8) -> Result<(), JedecError<B::Error>> {
        self.bus
            .transfer(&[opcode], &[], &mut [])
            .map_err(JedecError::Bus)
    }

    fn status(&mut self, opcode: u8) -> Result<u8, JedecError<B::Error>> {
        let mut status = [0];
        self.bus
            .transfer(&[opcode], &[], &mut status)
            .map_err(JedecError::Bus)?;
        Ok(status[0])
    }
}

impl<B: NorBus> ReadDevice for JedecNor<B> {
    type Error = JedecError<B::Error>;

    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), Self::Error> {
        let [a2, a1, a0] = self.address(block, offset, output.len())?;
        let address = block * BLOCK + offset;
        if let Some(result) = self.bus.read_mapped(address, output) {
            return result.map_err(JedecError::Bus);
        }
        self.bus
            .transfer(&[0x03, a2, a1, a0], &[], output)
            .map_err(JedecError::Bus)
    }
}

impl<B: NorBus> RawNor for JedecNor<B> {
    fn geometry(&self) -> Geometry {
        Geometry {
            block_size: BLOCK,
            block_count: self.config.block_count,
        }
    }
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        false
    }
    fn start_program(
        &mut self,
        block: u32,
        offset: u32,
        page: &[u8; PAGE],
    ) -> Result<(), Self::Error> {
        if !(offset as usize).is_multiple_of(PAGE) {
            return Err(JedecError::Range);
        }
        let [a2, a1, a0] = self.address(block, offset, PAGE)?;
        self.simple(0x06)?;
        self.bus
            .transfer(&[0x02, a2, a1, a0], page, &mut [])
            .map_err(JedecError::Bus)
    }
    fn start_erase(&mut self, block: u32) -> Result<(), Self::Error> {
        let [a2, a1, a0] = self.address(block, 0, 0)?;
        self.simple(0x06)?;
        self.bus
            .transfer(&[0x20, a2, a1, a0], &[], &mut [])
            .map_err(JedecError::Bus)
    }
    fn busy(&mut self) -> Result<bool, Self::Error> {
        Ok(self.status(0x05)? & 1 != 0)
    }
    fn erase_suspendable(&self) -> bool {
        self.config.suspend.is_some()
    }
    fn suspend_erase(&mut self) -> Result<(), Self::Error> {
        let opcode = self.config.suspend.ok_or(JedecError::Unsupported)?;
        self.simple(opcode)?;
        // tSUS: the part suspends, then WIP clears. If the erase finished
        // first there is nothing to resume, and the later RESUME is ignored
        // by the part (WIP then reads clear and the adapter is done).
        while self.busy()? {}
        Ok(())
    }
    fn resume_erase(&mut self) -> Result<(), Self::Error> {
        self.simple(self.config.resume)
    }
}

// SPDX-License-Identifier: BSD-3-Clause
