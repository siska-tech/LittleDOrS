//! Cached normalized powers for the Rust binary64 decimal converter.
//!
//! Rows contain `[most_significant_word, least_significant_word]`. The exponent
//! and rounding conventions match Rust's pinned `POWER_OF_FIVE_128` table.
//!
//! ```
//! let [high, low] = littlecore_pow5::BUILTIN.exponent(1).unwrap();
//! assert_eq!([high, low], [0xa000000000000000, 0]);
//! ```

#![no_std]
#![forbid(unsafe_code)]

pub type Entry = [u64; 2];
pub const MIN_EXPONENT: i32 = -342;
pub const MAX_EXPONENT: i32 = 308;
pub const TABLE_ROWS: usize = (MAX_EXPONENT - MIN_EXPONENT + 1) as usize;

const GROUP_ROWS: usize = 8;
const GROUP_BYTES: usize = 18;
const BLOCK_ROWS: usize = 32;
const BLOCK_BYTES: usize = BLOCK_ROWS / GROUP_ROWS * GROUP_BYTES + 2;
const BLOCKS: usize = TABLE_ROWS.div_ceil(BLOCK_ROWS);
pub const PACKED_BYTES: usize = TABLE_ROWS.div_ceil(GROUP_ROWS) * GROUP_BYTES + BLOCKS * 2;
const POW5: [u32; GROUP_ROWS] = [1, 5, 25, 125, 625, 3125, 15625, 78125];

#[cfg(any(feature = "raw-table", test))]
static RAW_POW5: &[u8; TABLE_ROWS * 16] = include_bytes!("pow5-reference.bin");
static PACKED_POW5: &[u8; PACKED_BYTES] = include_bytes!("pow5-packed.bin");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    OutOfRange,
    Malformed,
    Checksum,
}

/// A fixed-layout, immutable packed table borrowed from its storage.
#[derive(Clone, Copy)]
pub struct PackedTable<'a> {
    bytes: &'a [u8; PACKED_BYTES],
}

/// The trusted built-in table, ready to use from read-only memory.
pub const BUILTIN: PackedTable<'static> = PackedTable { bytes: PACKED_POW5 };

impl<'a> PackedTable<'a> {
    /// Checks the exact format and per-block CRCs once. CRC checks detect
    /// accidental storage corruption. The caller controls data provenance.
    pub fn verify(bytes: &'a [u8]) -> Result<Self, Error> {
        let bytes: &[u8; PACKED_BYTES] = bytes.try_into().map_err(|_| Error::Malformed)?;
        for (index, block) in bytes.chunks(BLOCK_BYTES).enumerate() {
            let (data, checksum) = block.split_at(block.len() - 2);
            if crc16(data, index).to_le_bytes() != checksum {
                return Err(Error::Checksum);
            }
            let (groups, _) = data.as_chunks::<GROUP_BYTES>();
            for (group_index, group) in groups.iter().enumerate() {
                let first = index * BLOCK_ROWS + group_index * GROUP_ROWS;
                let rows = (TABLE_ROWS - first).min(GROUP_ROWS);
                let fix = corrections(group);
                if group[7] < 128
                    || fix & (fix >> 1) & 0x5555 != 0
                    || fix & 3 != 0
                    || (u32::from(fix) >> (rows * 2)) != 0
                {
                    return Err(Error::Malformed);
                }
                if (1..rows).any(|step| expand(group, step)[0] >> 63 == 0) {
                    return Err(Error::Malformed);
                }
            }
        }
        Ok(Self { bytes })
    }

    /// Reads one row, without scanning, validating or decoding earlier rows.
    pub fn row(&self, index: usize) -> Result<Entry, Error> {
        if index >= TABLE_ROWS {
            return Err(Error::OutOfRange);
        }
        let group = index / GROUP_ROWS;
        let offset = group * GROUP_BYTES + group / (BLOCK_ROWS / GROUP_ROWS) * 2;
        let bytes = self
            .bytes
            .get(offset..offset + GROUP_BYTES)
            .ok_or(Error::Malformed)?;
        let bytes = bytes.try_into().map_err(|_| Error::Malformed)?;
        Ok(expand(bytes, index % GROUP_ROWS))
    }

    /// Reads the cached approximation for this decimal exponent.
    pub fn exponent(&self, exponent: i32) -> Result<Entry, Error> {
        self.row(exponent_index(exponent)?)
    }
}

fn exponent_index(exponent: i32) -> Result<usize, Error> {
    if (MIN_EXPONENT..=MAX_EXPONENT).contains(&exponent) {
        Ok((exponent - MIN_EXPONENT) as usize)
    } else {
        Err(Error::OutOfRange)
    }
}

/// Reads a reference row from the optional uncompressed table.
#[cfg(any(feature = "raw-table", test))]
pub fn raw_row(index: usize) -> Result<Entry, Error> {
    let (rows, _) = RAW_POW5.as_chunks::<16>();
    rows.get(index).map(read_entry).ok_or(Error::OutOfRange)
}

#[cfg(feature = "raw-table")]
pub fn raw_exponent(exponent: i32) -> Result<Entry, Error> {
    raw_row(exponent_index(exponent)?)
}

fn read_entry(bytes: &[u8; 16]) -> Entry {
    let &[a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = bytes;
    [
        u64::from_le_bytes([a, b, c, d, e, f, g, h]),
        u64::from_le_bytes([i, j, k, l, m, n, o, p]),
    ]
}

// Adapted from Littwren's MIT-licensed flash-compression PoC.
#[inline(never)]
fn expand(group: &[u8; GROUP_BYTES], step: usize) -> Entry {
    let [high, low] = read_entry(group.first_chunk().expect("18 bytes contain 16"));
    if step == 0 {
        return [high, low];
    }
    let multiplier = u64::from(POW5[step & (GROUP_ROWS - 1)]);
    let p0 = u64::from(low as u32) * multiplier;
    let p1 = (low >> 32) * multiplier + (p0 >> 32);
    let p2 = u64::from(high as u32) * multiplier + (p1 >> 32);
    let p3 = (high >> 32) * multiplier + (p2 >> 32);
    // For a normalized anchor and steps 1..=7, the fifth limb has 2..=17
    // significant bits, permitting a word-at-a-time right shift.
    let top = (p3 >> 32) as u32;
    let shift = u32::BITS - top.leading_zeros();
    let join = |lower: u32, upper: u32| lower >> shift | upper << (32 - shift);
    let low = (u64::from(join(p1 as u32, p2 as u32)) << 32) | u64::from(join(p0 as u32, p1 as u32));
    let high = (u64::from(join(p3 as u32, top)) << 32) | u64::from(join(p2 as u32, p3 as u32));
    let fix = u64::from((corrections(group) >> (step * 2)) & 3);
    let (low, carry) = low.overflowing_add(fix);
    [high.wrapping_add(u64::from(carry)), low]
}

fn corrections(group: &[u8; GROUP_BYTES]) -> u16 {
    u16::from_le_bytes([group[16], group[17]])
}

fn crc16(bytes: &[u8], index: usize) -> u16 {
    let mut crc = 0xffff ^ index as u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let mask = 0u16.wrapping_sub(crc >> 15);
            crc = (crc << 1) ^ (0x1021 & mask);
        }
    }
    crc
}

#[cfg(test)]
mod tests;
