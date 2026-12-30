#![no_std]

pub mod arena;
pub mod audio;
pub mod boot;
pub mod device;
pub mod display;
pub mod extended_memory;
pub mod foreground;
pub mod io_map;
pub mod io_timer;
pub mod io_wait;
pub mod ipc;
pub mod lifecycle;
#[cfg(feature = "app-lifecycle")]
pub mod launch;
pub mod lz4;
pub mod moves;
pub mod pixel;
pub mod resources;
pub mod services;
pub mod terminal;
pub mod xip;

use core::ops::Range;
use littledors_sdk::{ABI_MAJOR, ABI_MINOR};

pub const HEADER: usize = 64;
pub const COMPRESSED_PREFIX: usize = 12;
pub const COMPRESSED_MAGIC: &[u8; 4] = b"LZDM";
pub const FIXED: u32 = 0;
pub const RELOCATABLE: u32 = 1;
pub const APP_BASE: u32 = 0x2003_0000;
pub const SERVICE_BASE: u32 = 0x2002_0000;
pub const APP_BYTES: usize = 32 * 1024;
pub const SHELL_BASE: u32 = 0x2003_8000;
pub const SHELL_BYTES: usize = 16 * 1024;
pub const SERVICE_BYTES: usize = 16 * 1024;
pub const FIXED_SERVICE_SLOTS: usize = 4;
pub const SERVICE_SLOTS: usize = if cfg!(feature = "general-xsv-16") {
    16
} else if cfg!(feature = "general-xsv-8") {
    8
} else {
    FIXED_SERVICE_SLOTS
};
pub const STACK_GUARD_BYTES: usize = 32;
pub const STACK_GUARD: u8 = 0xa5;

/// Reserve fixed service ranges before placing relocatable entries.
pub fn service_slots(bases: &[Option<u32>]) -> Result<[usize; SERVICE_SLOTS], Error> {
    if bases.len() > SERVICE_SLOTS {
        return Err(Error::NoMemory);
    }
    let mut used = [false; SERVICE_SLOTS];
    let mut slots = [0; SERVICE_SLOTS];
    for (index, &base) in bases.iter().enumerate() {
        if let Some(base) = base {
            let offset = base.checked_sub(SERVICE_BASE).ok_or(Error::Address)? as usize;
            if !offset.is_multiple_of(SERVICE_BYTES) {
                return Err(Error::Address);
            }
            let slot = offset / SERVICE_BYTES;
            let occupied = used[..FIXED_SERVICE_SLOTS].get_mut(slot).ok_or(Error::Address)?;
            if *occupied {
                return Err(Error::Occupied);
            }
            *occupied = true;
            slots[index] = slot;
        }
    }
    for (index, base) in bases.iter().enumerate() {
        if base.is_none() {
            let slot = used
                .iter()
                .position(|&occupied| !occupied)
                .ok_or(Error::NoMemory)?;
            used[slot] = true;
            slots[index] = slot;
        }
    }
    Ok(slots)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Read,
    Format,
    Architecture,
    Abi,
    Integrity,
    Bounds,
    Entry,
    Relocation,
    NoMemory,
    Occupied,
    Address,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    App = 1,
    Service = 2,
}

#[derive(Debug)]
pub struct Module<'a> {
    bytes: &'a [u8],
    plan: LoadPlan,
    relocations: &'a [u8],
}

/// Metadata is exposed read-only through Module; validated load invariants
/// cannot be changed independently of the bytes used to derive them.
#[derive(Debug)]
pub struct Metadata {
    pub kind: Kind,
    pub required_minor: u8,
    pub base: u32,
    pub entry: u32,
    pub code: Range<usize>,
    pub rodata: Range<usize>,
    pub data: Range<usize>,
    pub bss: usize,
    pub stack: usize,
    pub ram: usize,
    pub relocatable: bool,
}

impl core::ops::Deref for Module<'_> {
    type Target = Metadata;

    fn deref(&self) -> &Metadata {
        &self.plan.metadata
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn aligned(size: usize, alignment: usize) -> Result<usize, Error> {
    Ok(size.checked_add(alignment - 1).ok_or(Error::Bounds)? & !(alignment - 1))
}

pub const STREAM_CHUNK_BYTES: usize = 2048;
const RELOCATION_CHUNK_BYTES: usize = 512;
const CRC_NIBBLES: [u32; 16] = [
    0x0000_0000,
    0x1db7_1064,
    0x3b6e_20c8,
    0x26d9_30ac,
    0x76dc_4190,
    0x6b6b_51f4,
    0x4db2_6158,
    0x5005_713c,
    0xedb8_8320,
    0xf00f_9344,
    0xd6d6_a3e8,
    0xcb61_b38c,
    0x9b64_c2b0,
    0x86d3_d2d4,
    0xa00a_e278,
    0xbdbd_f21c,
];

fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= u32::from(byte);
        crc = (crc >> 4) ^ CRC_NIBBLES[(crc & 15) as usize];
        crc = (crc >> 4) ^ CRC_NIBBLES[(crc & 15) as usize];
    }
    crc
}

pub fn checksum(bytes: &[u8]) -> u32 {
    let prefix = bytes.len().min(60);
    let crc = crc_update(u32::MAX, &bytes[..prefix]);
    let suffix = bytes.len().min(64);
    let crc = crc_update(crc, &[0; 4][..suffix - prefix]);
    !crc_update(crc, &bytes[suffix..])
}

#[derive(Debug)]
pub struct LoadPlan {
    header: [u8; HEADER],
    metadata: Metadata,
    image_end: usize,
    table_length: usize,
    checksum: u32,
}

impl core::ops::Deref for LoadPlan {
    type Target = Metadata;

    fn deref(&self) -> &Metadata {
        &self.metadata
    }
}

impl LoadPlan {
    pub fn inspect_compressed(
        prefix: &[u8; COMPRESSED_PREFIX],
        header: &[u8; HEADER],
        stored_bytes: usize,
    ) -> Result<(Self, usize), Error> {
        if &prefix[..4] != COMPRESSED_MAGIC || prefix[4..8] != [1, 1, 0, 0] {
            return Err(Error::Format);
        }
        let encoded = word(prefix, 8) as usize;
        let plan = Self::inspect(header, word(header, 56) as usize)?;
        if encoded == 0
            || (COMPRESSED_PREFIX + HEADER)
                .checked_add(encoded)
                .and_then(|size| size.checked_add(plan.table_length))
                != Some(stored_bytes)
        {
            return Err(Error::Bounds);
        }
        if plan.table_length > plan.ram - plan.image_end {
            return Err(Error::NoMemory);
        }
        Ok((plan, encoded))
    }

    /// Stage the relocation table in the still-uninitialized private tail.
    /// Verify and apply the exact same bytes without reopening the medium.
    #[inline(never)]
    pub fn load_compressed(
        &self,
        encoded: usize,
        destination: &mut [u8],
        base: u32,
        mut read: impl FnMut(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Loaded, Error> {
        let target = self.destination(destination, base)?;
        let result = (|| {
            let (image, tail) = target.split_at_mut(self.image_end);
            let table = tail.get_mut(..self.table_length).ok_or(Error::NoMemory)?;
            let mut scratch = [0; RELOCATION_CHUNK_BYTES];
            lz4::decode(encoded, image, &mut scratch, &mut read)?;
            self.check_image(image)?;
            let mut crc = crc_update(u32::MAX, &self.header[..60]);
            crc = crc_update(crc, &[0; 4]);
            crc = crc_update(crc, image);
            for chunk in table.chunks_mut(STREAM_CHUNK_BYTES) {
                read(chunk)?;
                crc = crc_update(crc, chunk);
            }
            if !crc != self.checksum {
                return Err(Error::Integrity);
            }
            read(&mut [])?;
            let mut previous = None;
            for offset in relocation_offsets(table) {
                let pointer = self.relocation(image, offset, previous)?;
                image[offset..offset + 4].copy_from_slice(&(base + pointer).to_le_bytes());
                previous = Some(offset);
            }
            tail.fill(0);
            let mut loaded = self.finish(target, base);
            loaded.format = littledors_sdk::memory_inventory::LZDM;
            Ok(loaded)
        })();
        if result.is_err() {
            target.fill(0);
        }
        result
    }

    pub fn inspect(bytes: &[u8; HEADER], file_bytes: usize) -> Result<Self, Error> {
        if file_bytes < HEADER || &bytes[..8] != b"LDM1\x01\x00\x40\x00" {
            return Err(Error::Format);
        }
        if bytes[8] != 1 {
            return Err(Error::Architecture);
        }
        let kind = match bytes[9] {
            1 => Kind::App,
            2 => Kind::Service,
            _ => return Err(Error::Format),
        };
        if bytes[10] != ABI_MAJOR || bytes[11] > ABI_MINOR {
            return Err(Error::Abi);
        }
        let flags = word(bytes, 12);
        if flags > RELOCATABLE {
            return Err(Error::Format);
        }
        if word(bytes, 56) as usize != file_bytes {
            return Err(Error::Bounds);
        }

        let mut cursor = HEADER;
        let mut section = |offset| {
            let start = cursor;
            let end = start
                .checked_add(word(bytes, offset) as usize)
                .ok_or(Error::Bounds)?;
            cursor = aligned(end, 4)?;
            if cursor > file_bytes {
                return Err(Error::Bounds);
            }
            Ok(start - HEADER..end - HEADER)
        };
        let code = section(24)?;
        let rodata = section(28)?;
        let data = section(32)?;
        let entry = word(bytes, 20);
        if entry & 1 != 0 || !code.contains(&(entry as usize)) || code.end - (entry as usize) < 2 {
            return Err(Error::Entry);
        }
        let base = word(bytes, 16);
        if base == 0 || base & 7 != 0 {
            return Err(Error::Address);
        }
        let bss = word(bytes, 36) as usize;
        let stack = word(bytes, 40) as usize;
        let ram = word(bytes, 44) as usize;
        let image_end = cursor - HEADER;
        let bss_end = image_end.checked_add(bss).ok_or(Error::Bounds)?;
        if stack < 128
            || stack & 7 != 0
            || ram & 7 != 0
            || aligned(bss_end, 8)?
                .checked_add(stack)
                .ok_or(Error::Bounds)?
                > ram
            || base.checked_add(ram as u32).is_none()
        {
            return Err(Error::Bounds);
        }
        let table_start = word(bytes, 48) as usize;
        let table_length = word(bytes, 52) as usize;
        if table_length == 0 {
            if table_start != 0 || cursor != file_bytes {
                return Err(Error::Bounds);
            }
        } else {
            if flags != RELOCATABLE
                || table_start != cursor
                || !table_length.is_multiple_of(4)
                || table_start.checked_add(table_length) != Some(file_bytes)
            {
                return Err(Error::Relocation);
            }
        };
        Ok(Self {
            header: *bytes,
            image_end,
            table_length,
            checksum: word(bytes, 60),
            metadata: Metadata {
                kind,
                required_minor: bytes[11],
                base,
                entry,
                code,
                rodata,
                data,
                bss,
                stack,
                ram,
                relocatable: flags == RELOCATABLE,
            },
        })
    }

    /// Load sequentially into an exclusive, unpublished destination. The reader
    /// must fill each slice and validate EOF/source lifetime on the empty call.
    pub fn load_stream(
        &self,
        header: &[u8; HEADER],
        destination: &mut [u8],
        base: u32,
        mut read: impl FnMut(&mut [u8]) -> Result<(), Error>,
    ) -> Result<Loaded, Error> {
        // The header is part of the same stream as the bytes which follow.
        if header != &self.header {
            return Err(Error::Format);
        }
        let target = self.destination(destination, base)?;
        let result = (|| {
            let mut crc = crc_update(u32::MAX, &header[..60]);
            crc = crc_update(crc, &[0; 4]);
            for chunk in target[..self.image_end].chunks_mut(STREAM_CHUNK_BYTES) {
                read(chunk)?;
                crc = crc_update(crc, chunk);
            }
            self.check_image(target)?;
            let mut scratch = [0; RELOCATION_CHUNK_BYTES];
            let mut previous = None;
            let mut remaining = self.table_length;
            while remaining != 0 {
                let count = remaining.min(scratch.len());
                let chunk = &mut scratch[..count];
                read(chunk)?;
                crc = crc_update(crc, chunk);
                for offset in relocation_offsets(chunk) {
                    let pointer = self.relocation(target, offset, previous)?;
                    target[offset..offset + 4].copy_from_slice(&(base + pointer).to_le_bytes());
                    previous = Some(offset);
                }
                remaining -= count;
            }
            if !crc != self.checksum {
                return Err(Error::Integrity);
            }
            read(&mut [])?;
            target[self.image_end..].fill(0);
            Ok(self.finish(target, base))
        })();
        if result.is_err() {
            target.fill(0);
        }
        result
    }

    fn check_image(&self, image: &[u8]) -> Result<(), Error> {
        for end in [self.code.end, self.rodata.end, self.data.end] {
            if image[end..aligned(end, 4)?].iter().any(|&byte| byte != 0) {
                return Err(Error::Format);
            }
        }
        if !thumb_entry_fits(image, &self.code, self.entry as usize) {
            return Err(Error::Entry);
        }
        Ok(())
    }

    fn relocation(
        &self,
        image: &[u8],
        offset: usize,
        previous: Option<usize>,
    ) -> Result<u32, Error> {
        let Metadata {
            base,
            code,
            rodata,
            data,
            bss,
            ..
        } = &self.metadata;
        let image_end = self.image_end;
        let bss_end = image_end + bss;
        if offset & 3 != 0
            || offset < data.start
            || offset.checked_add(4).is_none_or(|end| end > data.end)
            || previous.is_some_and(|last| offset <= last)
        {
            return Err(Error::Relocation);
        }
        let pointer = word(image, offset)
            .checked_sub(*base)
            .ok_or(Error::Relocation)?;
        let target = (pointer & !1) as usize;
        let in_bss = (image_end..bss_end).contains(&target);
        let valid = if pointer & 1 == 1 {
            thumb_entry_fits(image, code, target)
        } else {
            target & 3 == 0 && (rodata.contains(&target) || data.contains(&target) || in_bss)
        };
        if !valid {
            return Err(Error::Relocation);
        }
        Ok(pointer)
    }

    fn destination<'a>(&self, destination: &'a mut [u8], base: u32) -> Result<&'a mut [u8], Error> {
        if base == 0
            || base & 7 != 0
            || (!self.relocatable && base != self.base)
            || base.checked_add(self.ram as u32).is_none()
        {
            return Err(Error::Address);
        }
        destination.get_mut(..self.ram).ok_or(Error::NoMemory)
    }

    fn finish(&self, target: &mut [u8], base: u32) -> Loaded {
        let stack_offset = self.ram - self.stack;
        target[stack_offset..stack_offset + STACK_GUARD_BYTES].fill(STACK_GUARD);
        Loaded {
            base,
            entry: (base + self.entry) | 1,
            stack_top: base + self.ram as u32,
            stack_bottom: base + stack_offset as u32,
            writable_start: base + self.data.start as u32,
            readonly_flash: (0, 0),
            xip_generation: 0,
            bytes: self.ram,
            format: littledors_sdk::memory_inventory::RAM,
        }
    }
}

impl<'a> Module<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let header = bytes
            .get(..HEADER)
            .ok_or(Error::Format)?
            .try_into()
            .unwrap();
        let plan = LoadPlan::inspect(header, bytes.len())?;
        if plan.checksum != checksum(bytes) {
            return Err(Error::Integrity);
        }
        let image = &bytes[HEADER..HEADER + plan.image_end];
        let relocations = &bytes[HEADER + plan.image_end..];
        plan.check_image(image)?;
        let mut previous = None;
        for offset in relocation_offsets(relocations) {
            plan.relocation(image, offset, previous)?;
            previous = Some(offset);
        }
        Ok(Self {
            bytes: image,
            plan,
            relocations,
        })
    }

    pub fn load(&self, destination: &mut [u8], base: u32) -> Result<Loaded, Error> {
        let target = self.plan.destination(destination, base)?;
        target.fill(0);
        target[..self.bytes.len()].copy_from_slice(self.bytes);
        for offset in relocation_offsets(self.relocations) {
            let pointer = word(target, offset) - self.base;
            target[offset..offset + 4].copy_from_slice(&(base + pointer).to_le_bytes());
        }
        Ok(self.plan.finish(target, base))
    }
}

fn thumb_entry_fits(bytes: &[u8], code: &Range<usize>, offset: usize) -> bool {
    if !code.contains(&offset) || code.end - offset < 2 {
        return false;
    }
    let first = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
    first >> 11 < 0b11101 || code.end - offset >= 4
}

fn relocation_offsets(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&bytes| u32::from_le_bytes(bytes) as usize)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loaded {
    pub base: u32,
    pub entry: u32,
    pub stack_top: u32,
    pub stack_bottom: u32,
    pub bytes: usize,
    pub format: u8,
    writable_start: u32,
    readonly_flash: (u32, u32),
    xip_generation: u32,
}

impl Loaded {
    pub fn xip_extent(self) -> Option<u32> {
        self.xip_generation()
            .map(|_| self.readonly_flash.0 - HEADER as u32)
    }

    pub fn xip_generation(&self) -> Option<u32> {
        (self.xip_generation != 0).then_some(self.xip_generation)
    }

    pub fn set_xip_generation(&mut self, generation: u32) {
        debug_assert!(self.readonly_flash.0 != 0 && generation != 0);
        self.xip_generation = generation;
    }

    /// A dispatch buffer is bounded by the loaded image. Writes are restricted
    /// to initialized data, BSS and the usable stack. The guard is excluded.
    #[inline(never)]
    pub fn allows_buffer(&self, address: usize, len: usize, write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = address.checked_add(len) else {
            return false;
        };
        if !write
            && address >= self.readonly_flash.0 as usize
            && end <= self.readonly_flash.1 as usize
        {
            return true;
        }
        let start = if write {
            self.writable_start
        } else {
            self.base
        } as usize;
        let guard = self.stack_bottom as usize;
        address >= start
            && end <= self.stack_top as usize
            && (end <= guard || address >= guard + STACK_GUARD_BYTES)
    }
}

pub struct Slot {
    base: u32,
    capacity: usize,
    loaded: Option<Loaded>,
}

impl Slot {
    pub const fn new(base: u32, capacity: usize) -> Self {
        Self {
            base,
            capacity,
            loaded: None,
        }
    }

    pub fn load(&mut self, module: &Module<'_>, memory: &mut [u8]) -> Result<Loaded, Error> {
        if self.loaded.is_some() {
            return Err(Error::Occupied);
        }
        let capacity = self.capacity.min(memory.len());
        let image = module.load(&mut memory[..capacity], self.base)?;
        self.loaded = Some(image);
        Ok(image)
    }

    pub fn clear(&mut self, memory: &mut [u8]) -> Result<(), Error> {
        if let Some(image) = self.loaded {
            memory
                .get_mut(..image.bytes)
                .ok_or(Error::NoMemory)?
                .fill(0);
            self.loaded = None;
        }
        Ok(())
    }
}

#[cfg(all(target_arch = "arm", target_os = "none"))]
mod thumb_entry;
#[cfg(all(target_arch = "arm", target_os = "none"))]
pub use thumb_entry::invoke;

// LFS-7 WP-02. Declared last so that adding it moves no line of this file
// (panic locations in the firmware images stay byte-identical).
pub mod flash_arbiter;

#[cfg(test)]
mod power;

// Phase 11 M1.5 experimental Core ABI state machines (P1 gSPI, P3 UART ring).
// Declared last so existing panic line numbers stay byte-identical.
pub mod net_core;
