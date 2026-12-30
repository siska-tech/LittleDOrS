//! A5 — Virtual Display Backends (H0 Headless, H1 OLED MONO1, H2 E-Paper
//! GRAY2/MONO1 with HW-PENDING panel profiles, H3a PicoCalc RGB565, H3b
//! KAGURA-HD INDEX4) enforcing Display ABI 1.0/1.1 (`MAX_TRANSFER = 640 B`).

use crate::render::{DisplaySink, Palette16, row_stride_bytes};
use littledors_sdk::display::{Caps, Fence, Format, Handle, Kind, MAX_TRANSFER, Outcome, Rect as DisplayRect};
use littledors_sdk::{BUSY, INVALID, UNSUPPORTED};

/// Physical E-Paper panel profile (Research-03). All real-silicon timings and
/// Deep Sleep RAM retention behaviors remain `HW-PENDING` until measured on hardware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpdPanelProfile {
    pub name: &'static str,
    pub controller: &'static str,
    pub width: u16,
    pub height: u16,
    pub x_align: u8,
    pub busy_active_high: bool,
    pub supports_gray2_full: bool,
    pub supports_mono1_partial: bool,
    pub deep_sleep_retains_ram: Option<bool>,
    pub full_refresh_ms: u16,
    pub partial_refresh_ms: u16,
    pub ghosting_clean_limit: u8,
    /// Explicitly false until physical silicon qualification completes.
    pub hw_qualified: bool,
}

impl EpdPanelProfile {
    pub const LOGICAL_H2_480X240: Self = Self {
        name: "H2-Logical-480x240",
        controller: "Virtual-EPD",
        width: 480,
        height: 240,
        x_align: 8,
        busy_active_high: true,
        supports_gray2_full: true,
        supports_mono1_partial: true,
        deep_sleep_retains_ram: Some(true),
        full_refresh_ms: 2000,
        partial_refresh_ms: 300,
        ghosting_clean_limit: 5,
        hw_qualified: false,
    };

    /// Development candidate: Waveshare 3.7" 480x280 SSD1677 (loses RAM in Deep Sleep).
    pub const SSD1677_480X280: Self = Self {
        name: "Waveshare-3.7-480x280",
        controller: "SSD1677",
        width: 480,
        height: 280,
        x_align: 8,
        busy_active_high: true,
        supports_gray2_full: true,
        supports_mono1_partial: true,
        deep_sleep_retains_ram: Some(false),
        full_refresh_ms: 3000,
        partial_refresh_ms: 300,
        ghosting_clean_limit: 5,
        hw_qualified: false,
    };

    /// Low-power candidate: Good Display GDEY042T81 400x300 SSD1683.
    pub const SSD1683_400X300: Self = Self {
        name: "GDEY042T81-400x300",
        controller: "SSD1683",
        width: 400,
        height: 300,
        x_align: 8,
        busy_active_high: true,
        supports_gray2_full: true,
        supports_mono1_partial: true,
        deep_sleep_retains_ram: Some(true),
        full_refresh_ms: 2000,
        partial_refresh_ms: 300,
        ghosting_clean_limit: 5,
        hw_qualified: false,
    };

    /// Alternate candidate: Good Display GDEY037T03 416x240 UC8253 (active-low BUSY_N).
    pub const UC8253_416X240: Self = Self {
        name: "GDEY037T03-416x240",
        controller: "UC8253",
        width: 416,
        height: 240,
        x_align: 8,
        busy_active_high: false,
        supports_gray2_full: false,
        supports_mono1_partial: true,
        deep_sleep_retains_ram: None, // Unconfirmed on silicon
        full_refresh_ms: 2000,
        partial_refresh_ms: 300,
        ghosting_clean_limit: 5,
        hw_qualified: false,
    };
}

/// E-Paper controller SRAM state (enforces Research-03 static GRAY2 vs dynamic MONO1 rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpdRamState {
    Unknown,
    Mono1Differential,
    Gray2Static,
    LostAfterDeepSleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpdUpdateMode {
    None,
    Mono1Partial,
    Mono1Full,
    Gray2Full,
    GhostingCleanFull,
}

/// Select safe E-Paper update mode: NEVER attempts simultaneous GRAY2 + partial refresh.
pub const fn plan_epd_update(
    ram_state: EpdRamState,
    want_gray2: bool,
    partial_rect: bool,
    consecutive_partials: u8,
    ghosting_limit: u8,
) -> EpdUpdateMode {
    if matches!(ram_state, EpdRamState::Unknown | EpdRamState::LostAfterDeepSleep) {
        return if want_gray2 {
            EpdUpdateMode::Gray2Full
        } else {
            EpdUpdateMode::Mono1Full
        };
    }
    if want_gray2 {
        // 4-gray ALWAYS uses full refresh (2-bit controller RAM physics).
        return EpdUpdateMode::Gray2Full;
    }
    if consecutive_partials >= ghosting_limit {
        return EpdUpdateMode::GhostingCleanFull;
    }
    if partial_rect && matches!(ram_state, EpdRamState::Mono1Differential) {
        EpdUpdateMode::Mono1Partial
    } else {
        EpdUpdateMode::Mono1Full
    }
}

/// Deterministic virtual Display ABI 1.0/1.1 panel backed by caller-owned GRAM
/// and visible buffers. Supports `Mono1`, `Gray2`, `Gray4`, `Rgb565`, and `Index4`.
pub struct VirtualDisplay<'a> {
    caps: Caps,
    handle: Handle,
    stride: usize,
    gram: &'a mut [u8],
    visible: &'a mut [u8],
    palette: Palette16,
    next_ticket: u32,
    active_fence: Option<Fence>,
    cancelled: bool,
    stopped: bool,
    pub fail_next_present: bool,
    pub busy_stop_turns_remaining: u8,
    pub transfer_chunks: u32,
    pub transfer_bytes: u32,
    pub present_count: u32,
    pub partial_present_count: u32,
    pub full_present_count: u32,
}

impl<'a> VirtualDisplay<'a> {
    pub fn new(
        caps: Caps,
        generation: u32,
        gram: &'a mut [u8],
        visible: &'a mut [u8],
    ) -> Result<Self, i32> {
        if caps.width == 0 || caps.height == 0 || matches!(caps.format, Format::AsciiCell) {
            return Err(INVALID);
        }
        let stride = row_stride_bytes(caps.format, caps.width);
        let needed = stride.checked_mul(caps.height as usize).ok_or(INVALID)?;
        let g = gram.get_mut(..needed).ok_or(INVALID)?;
        let v = visible.get_mut(..needed).ok_or(INVALID)?;
        g.fill(0);
        v.fill(0);
        Ok(Self {
            caps,
            handle: Handle {
                display: 1,
                owner: 1,
                generation,
            },
            stride,
            gram: g,
            visible: v,
            palette: Palette16::DEFAULT,
            next_ticket: 1,
            active_fence: None,
            cancelled: false,
            stopped: false,
            fail_next_present: false,
            busy_stop_turns_remaining: 0,
            transfer_chunks: 0,
            transfer_bytes: 0,
            present_count: 0,
            partial_present_count: 0,
            full_present_count: 0,
        })
    }

    pub fn visible_bytes(&self) -> &[u8] {
        self.visible
    }

    pub const fn palette(&self) -> &Palette16 {
        &self.palette
    }

    /// Deterministic 64-bit FNV-1a hash of the visible framebuffer for Golden Image checks.
    pub fn visible_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in self.visible.iter() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// Read pixel at `(x, y)` as 8-bit RGB `(r, g, b)` for PPM/PNG Golden Image export.
    pub fn pixel_rgb8(&self, x: u16, y: u16) -> (u8, u8, u8) {
        if x >= self.caps.width || y >= self.caps.height {
            return (0, 0, 0);
        }
        let row_off = (y as usize) * self.stride;
        match self.caps.format {
            Format::Mono1 => {
                let b = self.visible[row_off + (x as usize) / 8];
                let on = (b & (0x80 >> (x % 8))) != 0;
                if on { (255, 255, 255) } else { (0, 0, 0) }
            }
            Format::Gray2 => {
                let b = self.visible[row_off + (x as usize) / 4];
                let v = (b >> (6 - (x % 4) * 2)) & 0x03;
                let g = v * 85;
                (g, g, g)
            }
            Format::Gray4 => {
                let b = self.visible[row_off + (x as usize) / 2];
                let v = if x % 2 == 0 { (b >> 4) & 0x0F } else { b & 0x0F };
                let g = v * 17;
                (g, g, g)
            }
            Format::Index4 => {
                let b = self.visible[row_off + (x as usize) / 2];
                let idx = if x % 2 == 0 { (b >> 4) & 0x0F } else { b & 0x0F };
                let rgb444 = self.palette.entries[idx as usize];
                let r = (((rgb444 >> 8) & 0x0F) as u8) * 17;
                let g = (((rgb444 >> 4) & 0x0F) as u8) * 17;
                let bl = ((rgb444 & 0x0F) as u8) * 17;
                (r, g, bl)
            }
            Format::Rgb565 => {
                let off = row_off + (x as usize) * 2;
                let w = u16::from_le_bytes([self.visible[off], self.visible[off + 1]]);
                let r = (((w >> 11) & 0x1F) as u8) << 3;
                let g = (((w >> 5) & 0x3F) as u8) << 2;
                let bl = ((w & 0x1F) as u8) << 3;
                (r, g, bl)
            }
            Format::AsciiCell => (0, 0, 0),
        }
    }

    fn copy_rect_into_gram(&mut self, rect: DisplayRect, src_stride: usize, payload: &[u8]) {
        for dy in 0..rect.height as usize {
            let py = rect.y as usize + dy;
            let dst_row = py * self.stride;
            let src_row = dy * src_stride;
            for dx in 0..rect.width as usize {
                let px = rect.x as usize + dx;
                match self.caps.format {
                    Format::Mono1 => {
                        let sb = payload[src_row + dx / 8];
                        let bit = (sb & (0x80 >> (dx % 8))) != 0;
                        let dm = 0x80u8 >> (px % 8);
                        let d = &mut self.gram[dst_row + px / 8];
                        if bit { *d |= dm; } else { *d &= !dm; }
                    }
                    Format::Gray2 => {
                        let sb = payload[src_row + dx / 4];
                        let v = (sb >> (6 - (dx % 4) * 2)) & 0x03;
                        let shift = 6 - (px % 4) * 2;
                        let d = &mut self.gram[dst_row + px / 4];
                        *d = (*d & !(0x03 << shift)) | (v << shift);
                    }
                    Format::Gray4 | Format::Index4 => {
                        let sb = payload[src_row + dx / 2];
                        let v = if dx % 2 == 0 { (sb >> 4) & 0x0F } else { sb & 0x0F };
                        let d = &mut self.gram[dst_row + px / 2];
                        if px % 2 == 0 {
                            *d = (*d & 0x0F) | (v << 4);
                        } else {
                            *d = (*d & 0xF0) | v;
                        }
                    }
                    Format::Rgb565 => {
                        let si = src_row + dx * 2;
                        let di = dst_row + px * 2;
                        self.gram[di] = payload[si];
                        self.gram[di + 1] = payload[si + 1];
                    }
                    Format::AsciiCell => {}
                }
            }
        }
    }
}

impl DisplaySink for VirtualDisplay<'_> {
    fn caps(&self) -> Caps {
        self.caps
    }

    fn handle(&self) -> Handle {
        self.handle
    }

    fn transfer(&mut self, rect: DisplayRect, stride: u32, payload: &[u8]) -> Result<Fence, i32> {
        if self.stopped {
            return Err(INVALID);
        }
        if self.active_fence.is_some() {
            return Err(BUSY);
        }
        let needed = self.caps.layout(self.caps.format, rect, stride)?;
        if needed > MAX_TRANSFER || payload.len() < needed {
            return Err(INVALID);
        }
        self.copy_rect_into_gram(rect, stride as usize, &payload[..needed]);
        self.transfer_chunks = self.transfer_chunks.saturating_add(1);
        self.transfer_bytes = self.transfer_bytes.saturating_add(needed as u32);
        let fence = Fence {
            handle: self.handle,
            ticket: self.next_ticket,
            kind: Kind::Transfer,
        };
        self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
        self.active_fence = Some(fence);
        self.cancelled = false;
        Ok(fence)
    }

    fn present(&mut self, rect: DisplayRect) -> Result<Fence, i32> {
        if self.stopped {
            return Err(INVALID);
        }
        if self.active_fence.is_some() {
            return Err(BUSY);
        }
        self.caps.check_present(rect)?;
        if !self.fail_next_present {
            self.visible.copy_from_slice(self.gram);
        }
        self.present_count = self.present_count.saturating_add(1);
        let is_full = rect.x == 0
            && rect.y == 0
            && rect.width == self.caps.width
            && rect.height == self.caps.height;
        if is_full {
            self.full_present_count = self.full_present_count.saturating_add(1);
        } else {
            self.partial_present_count = self.partial_present_count.saturating_add(1);
        }
        let fence = Fence {
            handle: self.handle,
            ticket: self.next_ticket,
            kind: Kind::Present,
        };
        self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
        self.active_fence = Some(fence);
        self.cancelled = false;
        Ok(fence)
    }

    fn poll(&mut self, fence: Fence) -> Result<Option<Outcome>, i32> {
        let Some(active) = self.active_fence else {
            return Err(INVALID);
        };
        if active != fence {
            return Err(INVALID);
        }
        self.active_fence = None;
        if self.cancelled {
            self.cancelled = false;
            return Ok(Some(Outcome::Cancelled));
        }
        if fence.kind == Kind::Present && self.fail_next_present {
            self.fail_next_present = false;
            return Ok(Some(Outcome::Failed));
        }
        Ok(Some(Outcome::Complete))
    }

    fn cancel(&mut self, fence: Fence) -> Result<(), i32> {
        if self.active_fence != Some(fence) {
            return Err(INVALID);
        }
        self.cancelled = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), i32> {
        if self.busy_stop_turns_remaining > 0 {
            self.busy_stop_turns_remaining -= 1;
            return Err(BUSY);
        }
        self.active_fence = None;
        self.cancelled = false;
        self.stopped = true;
        Ok(())
    }

    fn set_palette(&mut self, palette: &Palette16) -> Result<Fence, i32> {
        if self.caps.format != Format::Index4 {
            return Err(UNSUPPORTED);
        }
        if self.active_fence.is_some() {
            return Err(BUSY);
        }
        self.palette = *palette;
        let fence = Fence {
            handle: self.handle,
            ticket: self.next_ticket,
            kind: Kind::Palette,
        };
        self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
        self.active_fence = Some(fence);
        Ok(fence)
    }
}

/// H0 Headless / UART / USB CDC text console renderer (caller-owned buffer).
pub struct HeadlessConsole<'a> {
    buf: &'a mut [u8],
    pos: usize,
    pub cols: u16,
    pub rows: u16,
}

impl<'a> HeadlessConsole<'a> {
    pub fn new(buf: &'a mut [u8], cols: u16, rows: u16) -> Self {
        Self {
            buf,
            pos: 0,
            cols,
            rows,
        }
    }

    pub fn write_line(&mut self, line: &str) {
        self.write_str(line);
        self.write_str("\n");
    }

    pub fn write_str(&mut self, s: &str) {
        let b = s.as_bytes();
        let rem = self.buf.len().saturating_sub(self.pos);
        let n = b.len().min(rem);
        self.buf[self.pos..self.pos + n].copy_from_slice(&b[..n]);
        self.pos += n;
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.pos]).unwrap_or("")
    }

    pub const fn len(&self) -> usize {
        self.pos
    }

    pub const fn is_empty(&self) -> bool {
        self.pos == 0
    }
}
