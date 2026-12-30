use core::ops::Range;

use littledors_sdk::{ABI_MAJOR, ABI_MINOR};

use crate::{
    Error, HEADER, Kind, Loaded, STACK_GUARD, STACK_GUARD_BYTES, aligned, checksum,
    thumb_entry_fits, word,
};

pub const MAGIC: &[u8; 4] = b"LDX1";
pub const HYBRID_MAGIC: &[u8; 4] = b"LDH1";

pub fn is_descriptor(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC) || bytes.starts_with(HYBRID_MAGIC)
}

pub const FLASH_BASE: u32 = 0x1000_0000;
pub const FIRST_EXTENT: u32 = 0x1020_0000;
pub const SECTOR_BYTES: u32 = 4096;

pub const SLOT_BYTES: u32 = 256 * 1024;
pub const SLOTS: usize = 6;

pub fn slot(base: u32, kind: Kind) -> Result<(usize, u32, usize), Error> {
    use crate::{APP_BASE, APP_BYTES, FIXED_SERVICE_SLOTS, SERVICE_BASE, SERVICE_BYTES};
    let (index, capacity) = match (kind, base) {
        (Kind::App, APP_BASE) => (0, APP_BYTES),
        (Kind::Service, base) => {
            let offset = base.checked_sub(SERVICE_BASE).ok_or(Error::Address)? as usize;
            if !offset.is_multiple_of(SERVICE_BYTES) || offset / SERVICE_BYTES >= FIXED_SERVICE_SLOTS {
                return Err(Error::Address);
            }
            (2 + offset / SERVICE_BYTES, SERVICE_BYTES)
        }
        _ => return Err(Error::Address),
    };
    Ok((index, FIRST_EXTENT + index as u32 * SLOT_BYTES, capacity))
}

pub fn descriptor_extent(
    header: &[u8; HEADER],
    kind: Kind,
    flash_bytes: u32,
) -> Result<(usize, Range<u32>), Error> {
    if !is_descriptor(header) {
        return Err(Error::Format);
    }
    let (index, flash, capacity) = slot(word(header, 48), kind)?;
    if word(header, 16) != flash {
        return Err(Error::Address);
    }
    let stored = word(header, 56);
    let bytes = stored.checked_add(SECTOR_BYTES - 1).ok_or(Error::Bounds)? & !(SECTOR_BYTES - 1);
    if stored < HEADER as u32 || bytes > SLOT_BYTES {
        return Err(Error::Bounds);
    }
    let capacity = if header[4] == 2 { 360 * 1024 } else { capacity };
    if word(header, 44) as usize > capacity {
        return Err(Error::NoMemory);
    }
    Ok((index, extent(flash, bytes, flash_bytes)?))
}

/// The extent is supplied by board-owned configuration, before mapping Flash.
/// The preferred and actual Flash addresses must refer to the same CS0 extent.
pub fn extent(start: u32, bytes: u32, flash_bytes: u32) -> Result<Range<u32>, Error> {
    let limit = FLASH_BASE.checked_add(flash_bytes).ok_or(Error::Bounds)?;
    let end = start.checked_add(bytes).ok_or(Error::Bounds)?;
    if flash_bytes > 16 * 1024 * 1024
        || start < FIRST_EXTENT
        || end > limit
        || !start.is_multiple_of(SECTOR_BYTES)
        || bytes == 0
        || !bytes.is_multiple_of(SECTOR_BYTES)
    {
        return Err(Error::Address);
    }
    Ok(start..end)
}

/// Fixed Flash and SRAM links. All absolute references are resolved at link
/// time. Version 1 has no runtime relocation records.
#[derive(Debug)]
pub struct Plan<'a> {
    ram_base: u32,
    ram_bytes: usize,
    entry: u32,
    readonly: Range<u32>,
    initial_data: &'a [u8],
    initialized_bytes: usize,
    hot_bytes: usize,
    compressed: bool,
    dynamic: bool,
    stack: usize,
}

impl<'a> Plan<'a> {
    pub fn ram_base(&self) -> u32 {
        self.ram_base
    }

    pub fn ram_bytes(&self) -> usize {
        self.ram_bytes
    }

    pub fn dynamic(&self) -> bool {
        self.dynamic
    }

    pub fn mapped_bytes(&self) -> u32 {
        // The end of the payload is also the end of the unpadded package.
        (self.readonly.end - self.readonly.start + HEADER as u32 + self.initial_data.len() as u32)
            .next_multiple_of(SECTOR_BYTES)
    }

    pub fn inspect(
        mapped: &'a [u8],
        flash_start: u32,
        flash_bytes: u32,
        expected_kind: Kind,
    ) -> Result<Self, Error> {
        let mapped_bytes = u32::try_from(mapped.len()).map_err(|_| Error::Bounds)?;
        let header: &[u8; HEADER] = mapped
            .get(..HEADER)
            .ok_or(Error::Format)?
            .try_into()
            .unwrap();
        let (_, range) = descriptor_extent(header, expected_kind, flash_bytes)?;
        if range.start != flash_start || range.end - range.start != mapped_bytes {
            return Err(Error::Address);
        }
        let hybrid = header.starts_with(HYBRID_MAGIC);
        if !matches!(header[4], 1 | 2)
            || header[5..8] != [0, 64, 0]
            || header[8] != 1
            || header[9] != expected_kind as u8
            || header[13..16] != [0; 3]
            || header[12] > u8::from(hybrid)
            || (word(header, 52) != 0) != hybrid
        {
            return Err(Error::Format);
        }
        if header[10] != ABI_MAJOR || header[11] > ABI_MINOR {
            return Err(Error::Abi);
        }
        if word(header, 16) != flash_start {
            return Err(Error::Address);
        }
        let stored = word(header, 56) as usize;
        let package = mapped.get(..stored).ok_or(Error::Bounds)?;
        let code_bytes = word(header, 24) as usize;
        let readonly_bytes = word(header, 28) as usize;
        let data_bytes = word(header, 32) as usize;
        let bss = word(header, 36) as usize;
        let stack = word(header, 40) as usize;
        let ram_bytes = word(header, 44) as usize;
        let ram_base = word(header, 48);
        let code_end = HEADER.checked_add(code_bytes).ok_or(Error::Bounds)?;
        let readonly_end = code_end.checked_add(readonly_bytes).ok_or(Error::Bounds)?;
        let hot_bytes = word(header, 52) as usize;
        let initialized_bytes = hot_bytes.checked_add(data_bytes).ok_or(Error::Bounds)?;
        let initial_data = package.get(readonly_end..).ok_or(Error::Bounds)?;
        let compressed = header[12] == 1;
        if (!compressed && initial_data.len() != initialized_bytes)
            || (compressed && initial_data.is_empty())
            || !hot_bytes.is_multiple_of(4)
            || !code_bytes.is_multiple_of(2)
            || !readonly_end.is_multiple_of(4)
        {
            return Err(Error::Bounds);
        }
        if checksum(package) != word(header, 60) {
            return Err(Error::Integrity);
        }
        let entry = word(header, 20);
        let offset = (entry & !1).checked_sub(flash_start).ok_or(Error::Entry)? as usize;
        if entry & 1 == 0 || !thumb_entry_fits(package, &(HEADER..code_end), offset) {
            return Err(Error::Entry);
        }
        let initialized = aligned(initialized_bytes, 4)?
            .checked_add(bss)
            .ok_or(Error::Bounds)?;
        if !ram_base.is_multiple_of(8)
            || !ram_bytes.is_multiple_of(8)
            || !stack.is_multiple_of(8)
            || stack < STACK_GUARD_BYTES + 8
            || aligned(initialized, 8)?
                .checked_add(stack)
                .ok_or(Error::Bounds)?
                > ram_bytes
            || ram_base.checked_add(ram_bytes as u32).is_none()
        {
            return Err(Error::NoMemory);
        }
        Ok(Self {
            ram_base,
            ram_bytes,
            entry,
            readonly: flash_start + HEADER as u32..flash_start + readonly_end as u32,
            initial_data,
            initialized_bytes,
            hot_bytes,
            compressed,
            dynamic: header[4] == 2,
            stack,
        })
    }

    /// The caller supplies an exclusive reservation from a supported SRAM slot.
    pub fn load(&self, ram: &mut [u8], base: u32) -> Result<Loaded, Error> {
        if (!self.dynamic && base != self.ram_base)
            || !base.is_multiple_of(8)
            || base.checked_add(self.ram_bytes as u32).is_none()
        {
            return Err(Error::Address);
        }
        let target = ram.get_mut(..self.ram_bytes).ok_or(Error::NoMemory)?;
        target.fill(0);
        let initialized = &mut target[..self.initialized_bytes];
        if self.compressed {
            if let Err(error) = self.decode(initialized) {
                target.fill(0);
                return Err(error);
            }
        } else {
            initialized.copy_from_slice(self.initial_data);
        }
        #[cfg(target_arch = "arm")]
        if self.hot_bytes != 0 {
            // Complete SRAM writes before publishing executable code.
            unsafe { core::arch::asm!("dsb", "isb", options(nostack, preserves_flags)) };
        }
        let stack_offset = self.ram_bytes - self.stack;
        target[stack_offset..stack_offset + STACK_GUARD_BYTES].fill(STACK_GUARD);
        Ok(Loaded {
            base,
            entry: self.entry,
            stack_top: base + self.ram_bytes as u32,
            stack_bottom: base + stack_offset as u32,
            bytes: self.ram_bytes,
            writable_start: base + self.hot_bytes as u32,
            readonly_flash: (self.readonly.start, self.readonly.end),
            xip_generation: 0,
            format: if self.hot_bytes == 0 {
                littledors_sdk::memory_inventory::FLASH_XIP
            } else {
                littledors_sdk::memory_inventory::HYBRID
            },
        })
    }

    fn decode(&self, output: &mut [u8]) -> Result<(), Error> {
        let mut remaining = self.initial_data;
        crate::lz4::decode(remaining.len(), output, &mut [0; 128], |buffer| {
            let (chunk, rest) = remaining
                .split_at_checked(buffer.len())
                .ok_or(Error::Bounds)?;
            buffer.copy_from_slice(chunk);
            remaining = rest;
            Ok(())
        })
    }
}

/// The owner keeps its token until teardown has confirmed quiescence.
pub struct Leases {
    generations: [u32; SLOTS],
    mapped: [Option<u32>; SLOTS],
}

// Extent lengths are at most SLOT_BYTES. The high bit records that teardown
// could not establish quiescence and the window must remain reserved.
const HELD: u32 = 1 << 31;

impl Leases {
    pub const fn new() -> Self {
        Self {
            generations: [0; SLOTS],
            mapped: [None; SLOTS],
        }
    }

    pub fn acquire(&mut self, slot: usize) -> Result<u32, Error> {
        self.acquire_mapped(slot, 0)
    }

    pub fn acquire_mapped(&mut self, slot: usize, bytes: u32) -> Result<u32, Error> {
        if bytes > SLOT_BYTES {
            return Err(Error::Bounds);
        }
        let mapped = self.mapped.get_mut(slot).ok_or(Error::Address)?;
        if mapped.is_some() {
            return Err(Error::Occupied);
        }
        let generation = self.generations[slot]
            .checked_add(1)
            .ok_or(Error::NoMemory)?;
        self.generations[slot] = generation;
        *mapped = Some(bytes);
        Ok(generation)
    }

    pub fn release(&mut self, slot: usize, generation: u32) -> Result<(), Error> {
        let mapped = self.mapped.get_mut(slot).ok_or(Error::Address)?;
        if mapped.is_none_or(|bytes| bytes & HELD != 0) || self.generations[slot] != generation {
            return Err(Error::Occupied);
        }
        *mapped = None;
        Ok(())
    }

    pub fn mapped_bytes(&self) -> u32 {
        self.mapped
            .iter()
            .flatten()
            .map(|bytes| bytes & !HELD)
            .sum()
    }

    pub fn hold(&mut self, slot: usize, generation: u32) -> Result<(), Error> {
        let bytes = self.mapped.get_mut(slot).ok_or(Error::Address)?;
        let bytes = bytes.as_mut().ok_or(Error::Occupied)?;
        if self.generations[slot] != generation {
            return Err(Error::Occupied);
        }
        *bytes |= HELD;
        Ok(())
    }

    /// Live mapped bytes, total reserved windows and held windows.
    pub fn inventory(&self) -> (u32, u32, u32) {
        let mut live = 0;
        let mut windows = 0;
        let mut held = 0;
        for &bytes in self.mapped.iter().flatten() {
            windows += 1;
            if bytes & HELD != 0 {
                held += 1;
            } else {
                live += bytes;
            }
        }
        (live, windows, held)
    }
}

impl Default for Leases {
    fn default() -> Self {
        Self::new()
    }
}

/// Experimental / parameterized XIP extent window geometry (Phase 11 TC2).
///
/// The default product layouts are unchanged (`RP2350_4MIB` matches the
/// existing `FIRST_EXTENT`/`SLOT_BYTES`/`SLOTS` constants). `RP2040_4MIB`
/// keeps LittleFS (448 blocks at `0x1004_0000..0x1020_0000`) intact on 4 MiB
/// RP2040 boards/models. `RP2040_2MIB_EXPERIMENTAL` is for host/model study of
/// a shrunk-LittleFS 2 MiB Pico W partition only and requires separate product
/// approval before any default Flash layout or media migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub first_extent: u32,
    pub slot_bytes: u32,
    pub flash_bytes: u32,
    pub dynamic_ram_cap: usize,
}

impl Window {
    pub const RP2350_4MIB: Self = Self {
        first_extent: FIRST_EXTENT,
        slot_bytes: SLOT_BYTES,
        flash_bytes: 4 * 1024 * 1024,
        dynamic_ram_cap: 360 * 1024,
    };

    /// 4 MiB RP2040 experimental XIP window above `PARTITION_END` (`0x1020_0000`),
    /// preserving full compatibility with existing 448-block LittleFS media.
    pub const RP2040_4MIB: Self = Self {
        first_extent: FIRST_EXTENT,
        slot_bytes: SLOT_BYTES,
        flash_bytes: 4 * 1024 * 1024,
        dynamic_ram_cap: 16 * 1024,
    };

    /// Experimental 2 MiB Pico W window (`0x1018_0000..0x1020_0000`, 512 KiB =
    /// 6 x 64 KiB XIP slots + 128 KiB tail, or paired with a separate LDW1
    /// firmware extent). Incompatible with existing 448-block LittleFS volumes;
    /// requires explicit product approval and is never used by default profiles.
    pub const RP2040_2MIB_EXPERIMENTAL: Self = Self {
        first_extent: 0x1018_0000,
        slot_bytes: 64 * 1024,
        flash_bytes: 2 * 1024 * 1024,
        dynamic_ram_cap: 16 * 1024,
    };
}

pub fn slot_in(window: Window, base: u32, kind: Kind) -> Result<(usize, u32, usize), Error> {
    use crate::{APP_BASE, APP_BYTES, FIXED_SERVICE_SLOTS, SERVICE_BASE, SERVICE_BYTES};
    let (index, capacity) = match (kind, base) {
        (Kind::App, APP_BASE) => (0, APP_BYTES),
        (Kind::Service, base) => {
            let offset = base.checked_sub(SERVICE_BASE).ok_or(Error::Address)? as usize;
            if !offset.is_multiple_of(SERVICE_BYTES) || offset / SERVICE_BYTES >= FIXED_SERVICE_SLOTS {
                return Err(Error::Address);
            }
            (2 + offset / SERVICE_BYTES, SERVICE_BYTES)
        }
        _ => return Err(Error::Address),
    };
    let flash = window
        .first_extent
        .checked_add((index as u32).checked_mul(window.slot_bytes).ok_or(Error::Bounds)?)
        .ok_or(Error::Bounds)?;
    Ok((index, flash, capacity))
}

pub fn extent_in(window: Window, start: u32, bytes: u32) -> Result<Range<u32>, Error> {
    let limit = FLASH_BASE
        .checked_add(window.flash_bytes)
        .ok_or(Error::Bounds)?;
    let end = start.checked_add(bytes).ok_or(Error::Bounds)?;
    if window.flash_bytes > 16 * 1024 * 1024
        || start < window.first_extent
        || end > limit
        || !start.is_multiple_of(SECTOR_BYTES)
        || bytes == 0
        || !bytes.is_multiple_of(SECTOR_BYTES)
    {
        return Err(Error::Address);
    }
    Ok(start..end)
}

pub fn descriptor_extent_in(
    window: Window,
    header: &[u8; HEADER],
    kind: Kind,
) -> Result<(usize, Range<u32>), Error> {
    if !is_descriptor(header) {
        return Err(Error::Format);
    }
    let (index, flash, capacity) = slot_in(window, word(header, 48), kind)?;
    if word(header, 16) != flash {
        return Err(Error::Address);
    }
    let stored = word(header, 56);
    let bytes = stored.checked_add(SECTOR_BYTES - 1).ok_or(Error::Bounds)? & !(SECTOR_BYTES - 1);
    if stored < HEADER as u32 || bytes > window.slot_bytes {
        return Err(Error::Bounds);
    }
    let capacity = if header[4] == 2 {
        window.dynamic_ram_cap
    } else {
        capacity
    };
    if word(header, 44) as usize > capacity {
        return Err(Error::NoMemory);
    }
    Ok((index, extent_in(window, flash, bytes)?))
}

impl<'a> Plan<'a> {
    /// Inspect an `LDX1`/`LDH1` XIP capsule against an explicit [`Window`].
    /// Preserves ARMv6-M (`ISA=1`), ABI 1.0, CRC-32, Thumb entry, and SRAM
    /// guard/alignment validation identical to [`Self::inspect`].
    pub fn inspect_in(
        window: Window,
        mapped: &'a [u8],
        flash_start: u32,
        expected_kind: Kind,
    ) -> Result<Self, Error> {
        let mapped_bytes = u32::try_from(mapped.len()).map_err(|_| Error::Bounds)?;
        let header: &[u8; HEADER] = mapped
            .get(..HEADER)
            .ok_or(Error::Format)?
            .try_into()
            .unwrap();
        let (_, range) = descriptor_extent_in(window, header, expected_kind)?;
        if range.start != flash_start || range.end - range.start != mapped_bytes {
            return Err(Error::Address);
        }
        let hybrid = header.starts_with(HYBRID_MAGIC);
        if !matches!(header[4], 1 | 2)
            || header[5..8] != [0, 64, 0]
            || header[8] != 1
            || header[9] != expected_kind as u8
            || header[13..16] != [0; 3]
            || header[12] > u8::from(hybrid)
            || (word(header, 52) != 0) != hybrid
        {
            return Err(Error::Format);
        }
        if header[10] != ABI_MAJOR || header[11] > ABI_MINOR {
            return Err(Error::Abi);
        }
        if word(header, 16) != flash_start {
            return Err(Error::Address);
        }
        let stored = word(header, 56) as usize;
        let package = mapped.get(..stored).ok_or(Error::Bounds)?;
        let code_bytes = word(header, 24) as usize;
        let readonly_bytes = word(header, 28) as usize;
        let data_bytes = word(header, 32) as usize;
        let bss = word(header, 36) as usize;
        let stack = word(header, 40) as usize;
        let ram_bytes = word(header, 44) as usize;
        let ram_base = word(header, 48);
        let code_end = HEADER.checked_add(code_bytes).ok_or(Error::Bounds)?;
        let readonly_end = code_end.checked_add(readonly_bytes).ok_or(Error::Bounds)?;
        let hot_bytes = word(header, 52) as usize;
        let initialized_bytes = hot_bytes.checked_add(data_bytes).ok_or(Error::Bounds)?;
        let initial_data = package.get(readonly_end..).ok_or(Error::Bounds)?;
        let compressed = header[12] == 1;
        if (!compressed && initial_data.len() != initialized_bytes)
            || (compressed && initial_data.is_empty())
            || !hot_bytes.is_multiple_of(4)
            || !code_bytes.is_multiple_of(2)
            || !readonly_end.is_multiple_of(4)
        {
            return Err(Error::Bounds);
        }
        if checksum(package) != word(header, 60) {
            return Err(Error::Integrity);
        }
        let entry = word(header, 20);
        let offset = (entry & !1).checked_sub(flash_start).ok_or(Error::Entry)? as usize;
        if entry & 1 == 0 || !thumb_entry_fits(package, &(HEADER..code_end), offset) {
            return Err(Error::Entry);
        }
        let initialized = aligned(initialized_bytes, 4)?
            .checked_add(bss)
            .ok_or(Error::Bounds)?;
        if !ram_base.is_multiple_of(8)
            || !ram_bytes.is_multiple_of(8)
            || !stack.is_multiple_of(8)
            || stack < STACK_GUARD_BYTES + 8
            || aligned(initialized, 8)?
                .checked_add(stack)
                .ok_or(Error::Bounds)?
                > ram_bytes
            || ram_base.checked_add(ram_bytes as u32).is_none()
        {
            return Err(Error::NoMemory);
        }
        Ok(Self {
            ram_base,
            ram_bytes,
            entry,
            readonly: flash_start + HEADER as u32..flash_start + readonly_end as u32,
            initial_data,
            initialized_bytes,
            hot_bytes,
            compressed,
            dynamic: header[4] == 2,
            stack,
        })
    }
}
