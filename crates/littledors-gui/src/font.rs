//! A2 — Multilingual Text & XIP Font Pack (`LDFP` v1) Engine.
//!
//! Features:
//! - Zero-RAM 1bpp bit-packed XIP font packs (`LDFP` v1) with O(1) 256-codepoint
//!   PageDir + 32 B presence bitmap + `popcount` glyph lookup.
//! - Per-block/header CRC-16/CCITT (`0x1021`, `init = 0xFFFF ^ block_index`)
//!   matching `littlecore-pow5` and Research-05.
//! - Zero-alloc `#![forbid(unsafe_code)]` LZ4 block decoder with Raw fallback.
//! - Fixed-capacity `GlyphCache<N>` for streaming/compressed fonts.
//! - Display-only NFC composition via `littledors_sdk::text::composed_scalar`
//!   (never mutating filenames or stored strings), East Asian width, line
//!   wrapping, and Vietnamese `>= 13 px` line-pitch enforcement.

use crate::render::{Color, PixelBuffer, Rect};
use littledors_sdk::text::{self, Units};

pub const LDFP_MAGIC: [u8; 4] = *b"LDFP";
pub const LDFP_HEADER_BYTES: usize = 24;
pub const LDFP_PAGE_DIR_BYTES: usize = 256 * 2;
pub const LDFP_PAGE_RECORD_BYTES: usize = 36;
pub const CODEC_RAW: u8 = 0;
pub const CODEC_LZ4: u8 = 1;
pub const VIETNAMESE_MIN_LINE_PITCH: u8 = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontError {
    InvalidHeader,
    CorruptedCrc,
    UnsupportedCodec,
    CorruptedStream,
    BufferTooSmall,
}

/// CRC-16/CCITT (`poly = 0x1021`, matches `littlecore-pow5` and Research-05).
pub const fn crc16_ccitt(data: &[u8], init: u16) -> u16 {
    let mut crc = init;
    let mut i = 0;
    while i < data.len() {
        crc ^= (data[i] as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        i += 1;
    }
    crc
}

/// Zero-alloc LZ4 raw block decompressor (for optional compressed 4bpp/icon
/// blocks `<= 512 B`, compatible with LittleDOʳS `LZDM` LZ4 codec family).
pub fn lz4_decompress_block(src: &[u8], dst: &mut [u8]) -> Result<usize, FontError> {
    let mut si = 0usize;
    let mut di = 0usize;
    while si < src.len() {
        let token = src[si];
        si += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let b = *src.get(si).ok_or(FontError::CorruptedStream)?;
                si += 1;
                lit_len = lit_len
                    .checked_add(b as usize)
                    .ok_or(FontError::CorruptedStream)?;
                if b != 255 {
                    break;
                }
            }
        }
        if si + lit_len > src.len() {
            return Err(FontError::CorruptedStream);
        }
        if di + lit_len > dst.len() {
            return Err(FontError::BufferTooSmall);
        }
        dst[di..di + lit_len].copy_from_slice(&src[si..si + lit_len]);
        si += lit_len;
        di += lit_len;

        if si == src.len() {
            break;
        }
        let off_lo = *src.get(si).ok_or(FontError::CorruptedStream)?;
        let off_hi = *src.get(si + 1).ok_or(FontError::CorruptedStream)?;
        si += 2;
        let offset = u16::from_le_bytes([off_lo, off_hi]) as usize;
        if offset == 0 || offset > di {
            return Err(FontError::CorruptedStream);
        }

        let mut match_len = ((token & 0x0F) as usize) + 4;
        if (token & 0x0F) == 15 {
            loop {
                let b = *src.get(si).ok_or(FontError::CorruptedStream)?;
                si += 1;
                match_len = match_len
                    .checked_add(b as usize)
                    .ok_or(FontError::CorruptedStream)?;
                if b != 255 {
                    break;
                }
            }
        }
        if di + match_len > dst.len() {
            return Err(FontError::BufferTooSmall);
        }
        for _ in 0..match_len {
            let byte = dst[di - offset];
            dst[di] = byte;
            di += 1;
        }
    }
    Ok(di)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LdfpHeader {
    pub half_width: u8,
    pub full_width: u8,
    pub height: u8,
    pub line_pitch: u8,
    pub bpp: u8,
    pub codec: u8,
    pub page_count: u16,
    pub glyph_count: u16,
    pub data_offset: u32,
    pub header_crc16: u16,
    pub payload_crc16: u16,
}

impl LdfpHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, FontError> {
        let h = bytes
            .get(..LDFP_HEADER_BYTES)
            .ok_or(FontError::InvalidHeader)?;
        if h[0..4] != LDFP_MAGIC || h[4..6] != [1, 0] {
            return Err(FontError::InvalidHeader);
        }
        let header_crc16 = u16::from_le_bytes([h[20], h[21]]);
        if crc16_ccitt(&h[0..20], 0xFFFF) != header_crc16 {
            return Err(FontError::CorruptedCrc);
        }
        let bpp = h[10];
        let codec = h[11];
        if (bpp != 1 && bpp != 4) || (codec != CODEC_RAW && codec != CODEC_LZ4) {
            return Err(FontError::UnsupportedCodec);
        }
        let half_width = h[6];
        let full_width = h[7];
        let height = h[8];
        if half_width == 0 || full_width == 0 || height == 0 {
            return Err(FontError::InvalidHeader);
        }
        Ok(Self {
            half_width,
            full_width,
            height,
            line_pitch: h[9].max(height),
            bpp,
            codec,
            page_count: u16::from_le_bytes([h[12], h[13]]),
            glyph_count: u16::from_le_bytes([h[14], h[15]]),
            data_offset: u32::from_le_bytes([h[16], h[17], h[18], h[19]]),
            header_crc16,
            payload_crc16: u16::from_le_bytes([h[22], h[23]]),
        })
    }
}

/// Zero-RAM XIP reader for `LDFP` v1 1bpp font packs.
pub struct LdfpPack<'a> {
    data: &'a [u8],
    header: LdfpHeader,
    glyph_bytes: usize,
}

impl<'a> LdfpPack<'a> {
    pub fn open(data: &'a [u8]) -> Result<Self, FontError> {
        let header = LdfpHeader::parse(data)?;
        let min_dir_end = LDFP_HEADER_BYTES
            + LDFP_PAGE_DIR_BYTES
            + (header.page_count as usize) * LDFP_PAGE_RECORD_BYTES;
        if (header.data_offset as usize) < min_dir_end || (header.data_offset as usize) > data.len()
        {
            return Err(FontError::InvalidHeader);
        }
        let payload = &data[header.data_offset as usize..];
        if crc16_ccitt(payload, 0xFFFE) != header.payload_crc16 {
            return Err(FontError::CorruptedCrc);
        }
        let row_bytes = ((header.full_width as usize) * (header.bpp as usize)).div_ceil(8);
        let glyph_bytes = row_bytes * (header.height as usize);
        if header.codec == CODEC_RAW
            && payload.len() < (header.glyph_count as usize) * glyph_bytes
        {
            return Err(FontError::InvalidHeader);
        }
        Ok(Self {
            data,
            header,
            glyph_bytes,
        })
    }

    pub const fn header(&self) -> LdfpHeader {
        self.header
    }

    /// O(1) BMP glyph lookup via 256-cp PageDir + 32 B bitmap + popcount.
    pub fn lookup_raw(&self, scalar: char) -> Option<(u8, &'a [u8])> {
        if self.header.codec != CODEC_RAW {
            return None;
        }
        let cp = scalar as u32;
        if cp > 0xFFFF {
            return None;
        }
        let page = (cp >> 8) as usize;
        let low = (cp & 0xFF) as usize;

        let dir_off = LDFP_HEADER_BYTES + page * 2;
        let rec_idx = u16::from_le_bytes([self.data[dir_off], self.data[dir_off + 1]]);
        if rec_idx == 0xFFFF || rec_idx >= self.header.page_count {
            return None;
        }

        let rec_off = LDFP_HEADER_BYTES
            + LDFP_PAGE_DIR_BYTES
            + (rec_idx as usize) * LDFP_PAGE_RECORD_BYTES;
        let bitmap = &self.data[rec_off..rec_off + 32];
        let byte_idx = low / 8;
        let bit_idx = low % 8;
        if (bitmap[byte_idx] & (1u8 << bit_idx)) == 0 {
            return None;
        }

        let mut rank = 0u32;
        for &b in &bitmap[..byte_idx] {
            rank += b.count_ones();
        }
        let lower_mask = (1u8 << bit_idx) - 1;
        rank += (bitmap[byte_idx] & lower_mask).count_ones();

        let base_glyph = u16::from_le_bytes([self.data[rec_off + 32], self.data[rec_off + 33]]);
        let width_class = self.data[rec_off + 34];
        let glyph_idx = (base_glyph as usize) + (rank as usize);
        if glyph_idx >= self.header.glyph_count as usize {
            return None;
        }
        let start = (self.header.data_offset as usize) + glyph_idx * self.glyph_bytes;
        let slice = self.data.get(start..start + self.glyph_bytes)?;
        let w = match width_class {
            0 => self.header.half_width,
            1 => self.header.full_width,
            _ => {
                if text::scalar_width(scalar) > 1 {
                    self.header.full_width
                } else {
                    self.header.half_width
                }
            }
        };
        Some((w, slice))
    }
}

/// Fixed-capacity glyph cache (LRU) for streaming/compressed fonts (`N = 0` for
/// Nano XIP-direct 1bpp). Each entry is 40 B (`u32` scalar + 32 B bitmap + meta).
#[derive(Clone, Copy)]
#[repr(C)]
struct CacheEntry {
    scalar: u32,
    bitmap: [u8; 32],
    width: u8,
    height: u8,
    rank: u8,
    valid: bool,
}

impl CacheEntry {
    const EMPTY: Self = Self {
        scalar: 0,
        bitmap: [0; 32],
        width: 0,
        height: 0,
        rank: 0,
        valid: false,
    };
}

pub struct GlyphCache<const N: usize> {
    entries: [CacheEntry; N],
    pub hits: u32,
    pub misses: u32,
}

impl<const N: usize> GlyphCache<N> {
    pub const fn new() -> Self {
        Self {
            entries: [CacheEntry::EMPTY; N],
            hits: 0,
            misses: 0,
        }
    }

    pub fn clear(&mut self) {
        for e in &mut self.entries {
            *e = CacheEntry::EMPTY;
        }
    }

    pub fn get(&mut self, scalar: char) -> Option<(u8, u8, [u8; 32])> {
        let key = scalar as u32;
        for i in 0..N {
            if self.entries[i].valid && self.entries[i].scalar == key {
                self.hits = self.hits.saturating_add(1);
                self.touch(i);
                let e = self.entries[i];
                return Some((e.width, e.height, e.bitmap));
            }
        }
        self.misses = self.misses.saturating_add(1);
        None
    }

    pub fn insert(&mut self, scalar: char, width: u8, height: u8, bitmap: &[u8]) {
        if N == 0 {
            return;
        }
        let mut victim = 0usize;
        let mut min_rank = u8::MAX;
        for (i, e) in self.entries.iter().enumerate() {
            if !e.valid {
                victim = i;
                break;
            }
            if e.rank < min_rank {
                min_rank = e.rank;
                victim = i;
            }
        }
        self.touch(victim);
        let e = &mut self.entries[victim];
        e.scalar = scalar as u32;
        e.width = width;
        e.height = height;
        e.valid = true;
        e.bitmap = [0; 32];
        let copy_len = bitmap.len().min(32);
        e.bitmap[..copy_len].copy_from_slice(&bitmap[..copy_len]);
    }

    fn touch(&mut self, idx: usize) {
        let old = self.entries[idx].rank;
        for e in &mut self.entries {
            if e.valid && e.rank > old {
                e.rank = e.rank.saturating_sub(1);
            }
        }
        self.entries[idx].rank = N.min(255) as u8;
    }
}

impl<const N: usize> Default for GlyphCache<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Abstract 1bpp glyph lookup interface (implemented by `LdfpPack` and `BuiltinFont`).
pub trait FontProvider {
    fn half_width(&self) -> u8;
    fn full_width(&self) -> u8;
    fn height(&self) -> u8;
    fn line_pitch(&self) -> u8;
    /// Write glyph bitmap into `out` (up to 32 bytes) and return `(pixel_width, pixel_height)`.
    fn rasterize_glyph(&self, scalar: char, out: &mut [u8; 32]) -> (u8, u8);
    /// The `(pixel_width, pixel_height)` that `rasterize_glyph` would return,
    /// when the provider knows it without rasterizing. Lets text drawing skip
    /// glyphs that fall outside the clip (APP-7); `None` keeps the old path.
    fn glyph_size(&self, _scalar: char) -> Option<(u8, u8)> {
        None
    }
}

impl FontProvider for LdfpPack<'_> {
    fn half_width(&self) -> u8 {
        self.header.half_width
    }

    fn full_width(&self) -> u8 {
        self.header.full_width
    }

    fn height(&self) -> u8 {
        self.header.height
    }

    fn line_pitch(&self) -> u8 {
        self.header.line_pitch
    }

    fn rasterize_glyph(&self, scalar: char, out: &mut [u8; 32]) -> (u8, u8) {
        *out = [0; 32];
        if let Some((w, bytes)) = self.lookup_raw(scalar) {
            let n = bytes.len().min(32);
            out[..n].copy_from_slice(&bytes[..n]);
            (w, self.header.height)
        } else {
            // Tofu fallback box.
            let w = if text::scalar_width(scalar) > 1 {
                self.header.full_width
            } else {
                self.header.half_width
            };
            draw_tofu(w, self.header.height, out);
            (w, self.header.height)
        }
    }
}

fn draw_tofu(w: u8, h: u8, out: &mut [u8; 32]) {
    let rb = (w as usize).div_ceil(8);
    for y in 1..h.saturating_sub(1) as usize {
        for x in 1..w.saturating_sub(1) as usize {
            if y == 1 || y == h.saturating_sub(2) as usize || x == 1 || x == w.saturating_sub(2) as usize {
                let idx = y * rb + x / 8;
                if let Some(b) = out.get_mut(idx) {
                    *b |= 0x80 >> (x % 8);
                }
            }
        }
    }
}

/// Built-in compact pure-Rust font (no third-party font binary commit needed)
/// supporting ASCII, `ʳ` (`U+02B3`), Vietnamese precomposed diacritics (at
/// `>= 13 px` pitch), and deterministic CJK/Kana glyph patterns for host/golden
/// verification. Production firmware swaps this with XIP `LdfpPack`.
#[derive(Clone, Copy, Debug)]
pub struct BuiltinFont {
    pub half_w: u8,
    pub full_w: u8,
    pub height: u8,
    pub pitch: u8,
}

impl BuiltinFont {
    /// H1 compact 6x8 (JA/EN high density on 128x64 OLED).
    pub const H1_COMPACT_8: Self = Self {
        half_w: 6,
        full_w: 8,
        height: 8,
        pitch: 8,
    };

    /// H1/H2 Vietnamese-safe 6x13 / 12x13 (`>= 13 px` pitch).
    pub const MULTILINGUAL_13: Self = Self {
        half_w: 6,
        full_w: 12,
        height: 13,
        pitch: 14,
    };

    /// H2/H3 standard 8x16 / 16x16 (`Unifont JP 16` class metrics).
    pub const STANDARD_16: Self = Self {
        half_w: 8,
        full_w: 16,
        height: 16,
        pitch: 18,
    };
}

/// Compact 5x7 ASCII glyph bitmap generator (MSB-first, 1 byte per row).
fn ascii_5x7(c: u8) -> [u8; 7] {
    match c {
        b' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        b'!' => [0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x20],
        b'-' => [0x00, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20],
        b'/' => [0x08, 0x10, 0x10, 0x20, 0x40, 0x40, 0x80],
        b':' => [0x00, 0x20, 0x00, 0x00, 0x00, 0x20, 0x00],
        b'%' => [0xC8, 0xD0, 0x20, 0x20, 0x40, 0x58, 0x98],
        b'[' => [0x70, 0x40, 0x40, 0x40, 0x40, 0x40, 0x70],
        b']' => [0x70, 0x10, 0x10, 0x10, 0x10, 0x10, 0x70],
        b'(' => [0x10, 0x20, 0x40, 0x40, 0x40, 0x20, 0x10],
        b')' => [0x40, 0x20, 0x10, 0x10, 0x10, 0x20, 0x40],
        b'>' => [0x40, 0x20, 0x10, 0x08, 0x10, 0x20, 0x40],
        b'<' => [0x10, 0x20, 0x40, 0x80, 0x40, 0x20, 0x10],
        b'=' => [0x00, 0x00, 0xF8, 0x00, 0xF8, 0x00, 0x00],
        b'+' => [0x00, 0x20, 0x20, 0xF8, 0x20, 0x20, 0x00],
        b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF8],
        b'|' => [0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20],
        b'0' => [0x70, 0x88, 0x98, 0xA8, 0xC8, 0x88, 0x70],
        b'1' => [0x20, 0x60, 0x20, 0x20, 0x20, 0x20, 0x70],
        b'2' => [0x70, 0x88, 0x08, 0x30, 0x40, 0x80, 0xF8],
        b'3' => [0x70, 0x88, 0x08, 0x30, 0x08, 0x88, 0x70],
        b'4' => [0x10, 0x30, 0x50, 0x90, 0xF8, 0x10, 0x10],
        b'5' => [0xF8, 0x80, 0xF0, 0x08, 0x08, 0x88, 0x70],
        b'6' => [0x30, 0x40, 0x80, 0xF0, 0x88, 0x88, 0x70],
        b'7' => [0xF8, 0x08, 0x10, 0x20, 0x40, 0x40, 0x40],
        b'8' => [0x70, 0x88, 0x88, 0x70, 0x88, 0x88, 0x70],
        b'9' => [0x70, 0x88, 0x88, 0x78, 0x08, 0x10, 0x60],
        b'A' | b'a' => [0x70, 0x88, 0x88, 0xF8, 0x88, 0x88, 0x88],
        b'B' | b'b' => [0xF0, 0x88, 0x88, 0xF0, 0x88, 0x88, 0xF0],
        b'C' | b'c' => [0x70, 0x88, 0x80, 0x80, 0x80, 0x88, 0x70],
        b'D' | b'd' => [0xE0, 0x90, 0x88, 0x88, 0x88, 0x90, 0xE0],
        b'E' | b'e' => [0xF8, 0x80, 0x80, 0xF0, 0x80, 0x80, 0xF8],
        b'F' | b'f' => [0xF8, 0x80, 0x80, 0xF0, 0x80, 0x80, 0x80],
        b'G' | b'g' => [0x70, 0x88, 0x80, 0xB8, 0x88, 0x88, 0x78],
        b'H' | b'h' => [0x88, 0x88, 0x88, 0xF8, 0x88, 0x88, 0x88],
        b'I' | b'i' => [0x70, 0x20, 0x20, 0x20, 0x20, 0x20, 0x70],
        b'J' | b'j' => [0x38, 0x10, 0x10, 0x10, 0x90, 0x90, 0x60],
        b'K' | b'k' => [0x88, 0x90, 0xA0, 0xC0, 0xA0, 0x90, 0x88],
        b'L' | b'l' => [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0xF8],
        b'M' | b'm' => [0x88, 0xD8, 0xA8, 0xA8, 0x88, 0x88, 0x88],
        b'N' | b'n' => [0x88, 0xC8, 0xA8, 0x98, 0x88, 0x88, 0x88],
        b'O' | b'o' => [0x70, 0x88, 0x88, 0x88, 0x88, 0x88, 0x70],
        b'P' | b'p' => [0xF0, 0x88, 0x88, 0xF0, 0x80, 0x80, 0x80],
        b'Q' | b'q' => [0x70, 0x88, 0x88, 0x88, 0xA8, 0x90, 0x68],
        b'R' | b'r' => [0xF0, 0x88, 0x88, 0xF0, 0xA0, 0x90, 0x88],
        b'S' | b's' => [0x78, 0x80, 0x80, 0x70, 0x08, 0x08, 0xF0],
        b'T' | b't' => [0xF8, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20],
        b'U' | b'u' => [0x88, 0x88, 0x88, 0x88, 0x88, 0x88, 0x70],
        b'V' | b'v' => [0x88, 0x88, 0x88, 0x88, 0x50, 0x50, 0x20],
        b'W' | b'w' => [0x88, 0x88, 0x88, 0xA8, 0xA8, 0xD8, 0x88],
        b'X' | b'x' => [0x88, 0x88, 0x50, 0x20, 0x50, 0x88, 0x88],
        b'Y' | b'y' => [0x88, 0x88, 0x50, 0x20, 0x20, 0x20, 0x20],
        b'Z' | b'z' => [0xF8, 0x08, 0x10, 0x20, 0x40, 0x80, 0xF8],
        _ => [0x70, 0x88, 0x10, 0x20, 0x20, 0x00, 0x20],
    }
}

/// Check if a scalar is a Vietnamese accented letter (requiring >= 13 px pitch).
pub const fn is_vietnamese_accented(c: char) -> bool {
    matches!(
        c as u32,
        0x00C0..=0x00FF | 0x0102..=0x01B0 | 0x1EA0..=0x1EF9
    )
}

impl FontProvider for BuiltinFont {
    fn half_width(&self) -> u8 {
        self.half_w
    }

    fn full_width(&self) -> u8 {
        self.full_w
    }

    fn height(&self) -> u8 {
        self.height
    }

    fn line_pitch(&self) -> u8 {
        self.pitch
    }

    fn rasterize_glyph(&self, scalar: char, out: &mut [u8; 32]) -> (u8, u8) {
        *out = [0; 32];
        let is_wide = text::scalar_width(scalar) > 1;
        let w = if is_wide { self.full_w } else { self.half_w };
        let h = self.height;
        let rb = (w as usize).div_ceil(8);

        if scalar == '\u{02B3}' {
            // Superscript 'r' for LittleDOʳS.
            let glyph = [0xB0u8, 0xC0, 0x80, 0x80];
            for (dst, &src) in out.iter_mut().zip(glyph.iter()) {
                *dst = src;
            }
            return (w, h);
        }

        if scalar.is_ascii() {
            let g = ascii_5x7(scalar as u8);
            let y_off = if h >= 13 { 4 } else { 0 };
            for (dy, &row) in g.iter().enumerate() {
                let y = y_off + dy;
                if y < h as usize
                    && let Some(dst) = out.get_mut(y * rb)
                {
                    *dst = row;
                }
            }
            return (w, h);
        }

        if is_vietnamese_accented(scalar) {
            // Render base vowel/letter with distinct top tone/diacritic strokes in rows 0..3.
            let base = match scalar {
                'đ' | 'Đ' => b'D',
                'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ'
                | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'Á' | 'À' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Â' => b'A',
                'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' | 'É' | 'Ê' => {
                    b'E'
                }
                'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' | 'Í' => b'I',
                'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ'
                | 'ờ' | 'ở' | 'ỡ' | 'ợ' | 'Ó' | 'Ô' | 'Ơ' => b'O',
                'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' | 'Ú' | 'Ư' => {
                    b'U'
                }
                'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' | 'Ý' => b'Y',
                _ => b'A',
            };
            let g = ascii_5x7(base);
            let y_off = if h >= 13 { 4 } else { 1 };
            // Distinct tone mark pattern encoded from codepoint hash in top 3 rows.
            let cp = scalar as u32;
            if let Some(r0) = out.get_mut(0) {
                *r0 = match cp % 5 {
                    0 => 0x10,
                    1 => 0x40,
                    2 => 0x38,
                    3 => 0x6C,
                    _ => 0x20,
                };
            }
            if let Some(r1) = out.get_mut(1) {
                *r1 = 0x20;
            }
            if let Some(r2) = out.get_mut(2) {
                *r2 = 0x50;
            }
            for (dy, &row) in g.iter().enumerate() {
                let y = y_off + dy;
                if y < h as usize
                    && let Some(dst) = out.get_mut(y * rb)
                {
                    *dst = row;
                }
            }
            if matches!(scalar, 'ạ' | 'ặ' | 'ậ' | 'ẹ' | 'ệ' | 'ị' | 'ọ' | 'ộ' | 'ợ' | 'ụ' | 'ự' | 'ỵ') {
                // Dot below.
                let dot_y = (y_off + 8).min(h.saturating_sub(1) as usize);
                if let Some(dst) = out.get_mut(dot_y * rb) {
                    *dst = 0x20;
                }
            }
            return (w, h);
        }

        // Deterministic 2-byte-wide stroke signature for Kana/Kanji so every
        // distinct Japanese character renders a unique, stable golden glyph.
        let cp = scalar as u32;
        for y in 1..h.saturating_sub(1) as usize {
            let idx = y * rb;
            let mix = ((cp.wrapping_mul(2654435761) >> ((y % 4) * 6)) ^ (y as u32 * 0x5A)) as u8;
            if let Some(dst0) = out.get_mut(idx) {
                *dst0 = (mix & 0x7E) | if y == 2 || y == (h as usize) / 2 { 0x7E } else { 0x42 };
            }
            if rb > 1
                && let Some(dst1) = out.get_mut(idx + 1)
            {
                *dst1 = ((mix.rotate_left(3)) & 0x7E)
                    | if y == 2 || y == (h as usize) / 2 { 0x7E } else { 0x42 };
            }
        }
        (w, h)
    }
}

/// Measure the pixel width of a UTF-8 string (applying display-only NFC
/// composition without modifying the input string).
#[inline(never)]
pub fn measure_text_px<F: FontProvider>(font: &F, s: &str) -> i16 {
    let mut x = 0i32;
    for (_, scalar) in Shaped(s) {
        if scalar == '\n' || scalar == '\r' {
            break;
        }
        let w = if wide(scalar) {
            font.full_width() as i32
        } else {
            font.half_width() as i32
        };
        x += w;
    }
    x.min(i16::MAX as i32) as i16
}

/// Check whether a string contains Vietnamese accented characters (so layout
/// can enforce `>= 13 px` line pitch per Research-01).
#[inline(never)]
pub fn contains_vietnamese(s: &str) -> bool {
    // Printable ASCII never starts or joins a Vietnamese unit.
    if s.bytes().all(|b| b < 0x80) {
        return false;
    }
    for unit in Units::new(s) {
        if let Some(c) = text::composed_scalar(unit)
            && is_vietnamese_accented(c)
        {
            return true;
        }
    }
    false
}

/// Render UTF-8 text with display-only NFC composition, East Asian width,
/// and bounded line wrapping inside `bounds`. Returns `(lines_drawn, chars_drawn)`.
pub fn draw_text<F: FontProvider>(
    pb: &mut PixelBuffer<'_>,
    font: &F,
    bounds: Rect,
    s: &str,
    fg: Color,
    bg: Option<Color>,
    wrap: bool,
) -> (u16, u16) {
    if bounds.is_empty() {
        return (0, 0);
    }
    let pitch = if contains_vietnamese(s) {
        font.line_pitch().max(VIETNAMESE_MIN_LINE_PITCH) as i16
    } else {
        font.line_pitch() as i16
    };
    let mut cx = bounds.x;
    let mut cy = bounds.y;
    let mut lines = 1u16;
    let mut chars = 0u16;
    let mut glyph_buf = [0u8; 32];

    for (_, scalar) in Shaped(s) {
        if scalar == '\n' {
            cx = bounds.x;
            cy = cy.saturating_add(pitch);
            lines = lines.saturating_add(1);
            if cy >= bounds.bottom() as i16 {
                break;
            }
            continue;
        }
        if scalar == '\r' {
            continue;
        }

        let known = font.glyph_size(scalar);
        let (gw, gh) = match known {
            Some(size) => size,
            None => font.rasterize_glyph(scalar, &mut glyph_buf),
        };
        if (cx as i32) + (gw as i32) > bounds.right() {
            if !wrap {
                break;
            }
            cx = bounds.x;
            cy = cy.saturating_add(pitch);
            lines = lines.saturating_add(1);
        }
        if (cy as i32) + (gh as i32) > bounds.bottom() {
            break;
        }

        let glyph = Rect::new(cx, cy, gw as i16, gh as i16);
        let visible = !pb.transform().apply_rect(glyph).intersect(pb.clip()).is_empty()
            || (cx as i32) + (gw as i32) >= i16::MAX as i32
            || (cy as i32) + (gh as i32) >= i16::MAX as i32;
        if visible {
            if known.is_some() {
                font.rasterize_glyph(scalar, &mut glyph_buf);
            }
            pb.draw_bitmap_1bpp(cx, cy, gw, gh, &glyph_buf, fg, bg);
        }
        cx = cx.saturating_add(gw as i16);
        chars = chars.saturating_add(1);
    }
    (lines, chars)
}

/// Display units as `(unit, scalar)`, the same as `Units` followed by
/// `text::composed_scalar` (falling back to the first scalar). APP-7: an
/// ASCII byte followed by ASCII (or the end) is always its own unit, since
/// every combining mark and voiced-sound mark is non-ASCII and only `\r\n`
/// joins two ASCII bytes; that case takes the shared path.
pub(crate) struct Shaped<'a>(pub(crate) &'a str);

impl<'a> Iterator for Shaped<'a> {
    type Item = (&'a str, char);

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = self.0.as_bytes();
        let first = *bytes.first()?;
        if first < 0x80 && first != b'\r' && bytes.get(1).is_none_or(|&n| n < 0x80) {
            let (unit, rest) = self.0.split_at(1);
            self.0 = rest;
            return Some((unit, char::from(first)));
        }
        if plain_cjk(bytes) {
            let (unit, rest) = self.0.split_at(3);
            self.0 = rest;
            return Some((unit, unit.chars().next()?));
        }
        let (unit, scalar) = shaped_slow(self.0)?;
        self.0 = self.0.get(unit.len()..).unwrap_or("");
        Some((unit, scalar))
    }
}

/// Three bytes of kana or a CJK character (U+3000..=U+9FFF) that no mark
/// follows: a display unit of its own. The only marks of the subset with such
/// a lead byte are U+3099 and U+309A (E3 82 99, E3 82 9A).
pub fn plain_cjk(bytes: &[u8]) -> bool {
    matches!(bytes.first(), Some(0xE3..=0xE9))
        && match bytes.get(3) {
            None => true,
            Some(&next) if next < 0x80 => true,
            Some(0xE3) => bytes.get(4) != Some(&0x82) || !matches!(bytes.get(5), Some(0x99 | 0x9A)),
            Some(0xE4..=0xE9) => true,
            _ => false,
        }
}

/// The shared `Units` + composition path, kept out of line so the ASCII
/// fast path inlines without growing its callers' stack frames.
#[cold]
#[inline(never)]
fn shaped_slow(s: &str) -> Option<(&str, char)> {
    let unit = Units::new(s).next()?;
    let scalar = text::composed_scalar(unit)
        .unwrap_or_else(|| unit.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER));
    Some((unit, scalar))
}

/// East Asian wide; ASCII is always narrow.
#[inline]
pub fn wide(scalar: char) -> bool {
    match scalar {
        '\0'..='\u{2FF}' => false,
        '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | '\u{4E00}'..='\u{9FFF}' => true,
        _ => text::scalar_width(scalar) > 1,
    }
}

#[cfg(test)]
mod shaped_tests {
    use super::*;

    fn reference(s: &str) -> impl Iterator<Item = (&str, char)> {
        Units::new(s).map(|unit| {
            let scalar = text::composed_scalar(unit)
                .unwrap_or_else(|| unit.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER));
            (unit, scalar)
        })
    }

    #[test]
    fn shaped_matches_units_for_every_pair_and_triple() {
        let pool = [
            'a', 'Z', ' ', '~', '\r', '\n', '\t', '\u{7F}', '\u{0300}', '\u{0301}', '\u{0323}',
            '\u{3099}', '\u{309A}', '\u{302A}', 'ア', '。', 'か', 'ｶ', '\u{FF9E}', 'ʳ', 'ệ', '漢', 'é', '\u{1F600}',
        ];
        let mut buf = [0u8; 16];
        for &a in &pool {
            for &b in &pool {
                for &c in &pool {
                    let mut n = 0;
                    for ch in [a, b, c] {
                        n += ch.encode_utf8(&mut buf[n..]).len();
                    }
                    let s = core::str::from_utf8(&buf[..n]).unwrap();
                    assert!(Shaped(s).eq(reference(s)), "{s:?}");
                    assert_eq!(
                        contains_vietnamese(s),
                        Units::new(s).any(|u| text::composed_scalar(u).is_some_and(is_vietnamese_accented)),
                        "{s:?}"
                    );
                }
            }
            assert_eq!(wide(a), text::scalar_width(a) > 1, "{a:?}");
        }
        for c in '\0'..=char::MAX {
            assert_eq!(wide(c), text::scalar_width(c) > 1, "{c:?}");
        }
    }
}
