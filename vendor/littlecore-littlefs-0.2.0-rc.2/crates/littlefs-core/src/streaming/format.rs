// SPDX-License-Identifier: BSD-3-Clause
//! Explicit formatting for the bounded writer's LittleFS v2.1 layout.

use super::{crc_update, Geometry, ReadDevice, CRC_INIT};

pub const FORMAT_BLOCK_SIZE: u32 = 4096;
pub const FORMAT_PAGE_SIZE: usize = 256;

/// An exclusive NOR partition. Capacity describes the accessible partition,
/// starting at block zero, and must exactly match the requested geometry.
///
/// Reads observe successful erases and programs. A successful sync makes all
/// preceding changes durable. Erase restores all bits in the block to one.
/// Program clears bits only. Do not allow concurrent access during format.
pub trait FormatDevice: ReadDevice {
    fn capacity_bytes(&self) -> u64;
    fn read_size(&self) -> u32;
    fn program_size(&self) -> u32;
    fn erase_block(&mut self, block: u32) -> Result<(), Self::Error>;
    fn program_page(
        &mut self,
        block: u32,
        page: &[u8; FORMAT_PAGE_SIZE],
    ) -> Result<(), Self::Error>;
    fn sync(&mut self) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatError<E> {
    InvalidGeometry,
    CapacityMismatch,
    InvalidAlignment,
    Erase { block: u32, error: E },
    Program(E),
    Sync(E),
    Read(E),
    VerificationFailed,
}

/// Destroy the filesystem in the explicitly specified partition.
///
/// This profile uses 4096-byte blocks, 256-byte programs and a 256-byte
/// caller-owned page cache. The read alignment must divide 256. Formatting
/// reserves just the fixed superblock pair, so it needs no lookahead
/// allocation. The compatible RW profile uses a 32-byte lookahead bitmap.
/// Other blocks are left for the allocator to erase before reuse.
///
/// Both old anchor blocks are erased and synced before publishing the new
/// CRC-protected empty root. A cut before invalidation can leave the old
/// filesystem visible. After invalidation, mounting either fails or sees the
/// complete empty filesystem once its commit has reached the medium. A
/// reported I/O failure can occur after its effect reached the medium.
/// Existing volume contents are not guaranteed to survive, and this
/// operation is not a secure erase. Mount never invokes it.
pub fn format<D: FormatDevice>(
    device: &mut D,
    geometry: Geometry,
    cache: &mut [u8; FORMAT_PAGE_SIZE],
) -> Result<(), FormatError<D::Error>> {
    const PAGE: u32 = FORMAT_PAGE_SIZE as u32;
    if geometry.block_size != FORMAT_BLOCK_SIZE
        || geometry.block_count < 2
        || geometry.block_count > u32::MAX / 2
    {
        return Err(FormatError::InvalidGeometry);
    }
    let capacity = u64::from(geometry.block_size) * u64::from(geometry.block_count);
    if device.capacity_bytes() != capacity {
        return Err(FormatError::CapacityMismatch);
    }
    let read = device.read_size();
    if !read.is_power_of_two() || read > PAGE || device.program_size() != PAGE {
        return Err(FormatError::InvalidAlignment);
    }

    for block in 0..2 {
        device
            .erase_block(block)
            .map_err(|error| FormatError::Erase { block, error })?;
    }
    device.sync().map_err(FormatError::Sync)?;

    // Check both invalidated anchors before publishing. The next page on
    // block zero is also the erased page described by the FCRC below.
    for block in 0..2 {
        let pages = if block == 0 { 2 } else { 1 };
        for index in 0..pages {
            device
                .read(block, index * PAGE, cache)
                .map_err(FormatError::Read)?;
            if cache.iter().any(|&byte| byte != 0xff) {
                return Err(FormatError::VerificationFailed);
            }
        }
    }

    let erased_crc = crc_update(CRC_INIT, cache);
    let root = encode_root(geometry, erased_crc);
    cache[..root.len()].copy_from_slice(&root);
    device
        .program_page(0, cache)
        .map_err(FormatError::Program)?;
    device.sync().map_err(FormatError::Sync)?;
    device.read(0, 0, cache).map_err(FormatError::Read)?;
    if cache[..root.len()] != root || cache[root.len()..].iter().any(|&byte| byte != 0xff) {
        return Err(FormatError::VerificationFailed);
    }
    Ok(())
}

fn encode_root(geometry: Geometry, erased_crc: u32) -> [u8; 64] {
    let mut page = [0; 64];
    page[..4].copy_from_slice(&1u32.to_le_bytes());
    let mut previous = u32::MAX;
    let mut cursor = 4;
    let mut tag = |page: &mut [u8], raw: u32, body: &[u8]| {
        page[cursor..cursor + 4].copy_from_slice(&(raw ^ previous).to_be_bytes());
        cursor += 4;
        page[cursor..cursor + body.len()].copy_from_slice(body);
        cursor += body.len();
        previous = raw;
    };
    tag(&mut page, 0x0ff0_0008, b"littlefs");
    let mut superblock = [0; 24];
    for (field, value) in superblock.as_chunks_mut::<4>().0.iter_mut().zip([
        0x0002_0001,
        geometry.block_size,
        geometry.block_count,
        255,
        i32::MAX as u32,
        1022,
    ]) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    tag(&mut page, 0x2010_0018, &superblock);
    let mut fcrc = [0; 8];
    fcrc[..4].copy_from_slice(&(FORMAT_PAGE_SIZE as u32).to_le_bytes());
    fcrc[4..].copy_from_slice(&erased_crc.to_le_bytes());
    tag(&mut page, 0x5fff_fc08, &fcrc);
    let skip = (FORMAT_PAGE_SIZE - cursor - 4) as u32;
    let ccrc = 0x500f_fc00 | skip;
    page[cursor..cursor + 4].copy_from_slice(&(ccrc ^ previous).to_be_bytes());
    let crc = crc_update(CRC_INIT, &page[..cursor + 4]);
    page[cursor + 4..cursor + 8].copy_from_slice(&crc.to_le_bytes());
    page
}
