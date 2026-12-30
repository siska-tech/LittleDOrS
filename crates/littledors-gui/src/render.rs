//! A1 — Rendering Foundation: Format-Aware Band/Tile Rasterizer, Dirty Rects,
//! Coordinate Transform, Clipping, Palette Mapping, and Bounded Display ABI
//! Transfer Queue (`MAX_TRANSFER = 640 B`, Fence/Cancel/STOP/Generation).

use littledors_sdk::display::{
    self, Caps, Fence, Format, Handle, MAX_TRANSFER, Outcome, PALETTE_BYTES,
    Rect as DisplayRect,
};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED};

/// Compact 8-byte signed GUI rectangle (matches Research-02 layout).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i16,
    pub y: i16,
    pub w: i16,
    pub h: i16,
}

const _: () = assert!(core::mem::size_of::<Rect>() == 8);

impl Rect {
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    pub const fn new(x: i16, y: i16, w: i16, h: i16) -> Self {
        Self { x, y, w, h }
    }

    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn right(self) -> i32 {
        self.x as i32 + self.w as i32
    }

    pub const fn bottom(self) -> i32 {
        self.y as i32 + self.h as i32
    }

    pub const fn area(self) -> i32 {
        if self.is_empty() {
            0
        } else {
            (self.w as i32) * (self.h as i32)
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::EMPTY;
        }
        let x0 = (self.x as i32).max(other.x as i32);
        let y0 = (self.y as i32).max(other.y as i32);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self {
                x: x0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                y: y0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                w: (x1 - x0).clamp(0, i16::MAX as i32) as i16,
                h: (y1 - y0).clamp(0, i16::MAX as i32) as i16,
            }
        }
    }

    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = (self.x as i32).min(other.x as i32);
        let y0 = (self.y as i32).min(other.y as i32);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self {
            x: x0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            y: y0.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            w: (x1 - x0).clamp(0, i16::MAX as i32) as i16,
            h: (y1 - y0).clamp(0, i16::MAX as i32) as i16,
        }
    }

    pub const fn contains_point(self, px: i16, py: i16) -> bool {
        !self.is_empty()
            && (px as i32) >= (self.x as i32)
            && (px as i32) < self.right()
            && (py as i32) >= (self.y as i32)
            && (py as i32) < self.bottom()
    }

    /// Align X and W outward to `align` pixels (e.g. 8 px for E-Paper) within viewport.
    pub fn align_x(self, align: u8, max_w: u16) -> Self {
        if self.is_empty() || align <= 1 {
            return self;
        }
        let a = align as i32;
        let x0 = ((self.x as i32).max(0) / a) * a;
        let x1 = ((self.right().min(max_w as i32) + a - 1) / a) * a;
        let clamped_x1 = x1.min(max_w as i32);
        Self {
            x: x0 as i16,
            y: self.y,
            w: (clamped_x1 - x0).max(0) as i16,
            h: self.h,
        }
    }

    pub fn to_display_rect(self) -> Option<DisplayRect> {
        if self.is_empty() || self.x < 0 || self.y < 0 {
            return None;
        }
        Some(DisplayRect {
            x: self.x as u16,
            y: self.y as u16,
            width: self.w as u16,
            height: self.h as u16,
        })
    }
}

/// 2D integer translation transform (zero float, panic-free).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transform2D {
    pub tx: i16,
    pub ty: i16,
}

impl Transform2D {
    pub const IDENTITY: Self = Self { tx: 0, ty: 0 };

    pub const fn translate(tx: i16, ty: i16) -> Self {
        Self { tx, ty }
    }

    pub const fn apply_xy(self, x: i16, y: i16) -> (i32, i32) {
        (x as i32 + self.tx as i32, y as i32 + self.ty as i32)
    }

    pub fn apply_rect(self, r: Rect) -> Rect {
        Rect {
            x: (r.x as i32 + self.tx as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            y: (r.y as i32 + self.ty as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            w: r.w,
            h: r.h,
        }
    }
}

/// Format-agnostic logical color (RGB565 canonical + index/gray/mono mapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// Canonical RGB565 value (also used for luminance conversion).
    pub rgb565: u16,
    /// Optional explicit 4-bit palette index (`0..=15`) for `Index4`.
    pub index4: u8,
}

impl Color {
    pub const BLACK: Self = Self {
        rgb565: 0x0000,
        index4: 0,
    };
    pub const WHITE: Self = Self {
        rgb565: 0xFFFF,
        index4: 15,
    };
    pub const DARK_GRAY: Self = Self {
        rgb565: 0x528A,
        index4: 5,
    };
    pub const LIGHT_GRAY: Self = Self {
        rgb565: 0xAD55,
        index4: 10,
    };
    pub const ACCENT_BLUE: Self = Self {
        rgb565: 0x03DF,
        index4: 9,
    };
    pub const ACCENT_GREEN: Self = Self {
        rgb565: 0x07E0,
        index4: 2,
    };
    pub const ACCENT_AMBER: Self = Self {
        rgb565: 0xFD20,
        index4: 11,
    };
    pub const ACCENT_RED: Self = Self {
        rgb565: 0xF800,
        index4: 4,
    };

    pub const fn from_rgb565(rgb565: u16) -> Self {
        Self {
            rgb565,
            index4: ((rgb565 >> 12) as u8) & 0x0F,
        }
    }

    pub const fn from_index4(idx: u8) -> Self {
        let i = idx & 0x0F;
        let g = (i as u16) << 1;
        Self {
            rgb565: (g << 11) | ((g << 1) << 5) | g,
            index4: i,
        }
    }

    /// Approximate 8-bit luma (`0..=255`) from RGB565 using integer shifts.
    pub const fn luma8(self) -> u8 {
        let r = ((self.rgb565 >> 11) & 0x1F) * 8;
        let g = ((self.rgb565 >> 5) & 0x3F) * 4;
        let b = (self.rgb565 & 0x1F) * 8;
        ((r * 77 + g * 150 + b * 29) >> 8) as u8
    }

    pub const fn to_mono1(self) -> u8 {
        if self.luma8() >= 128 { 1 } else { 0 }
    }

    pub const fn to_gray2(self) -> u8 {
        self.luma8() >> 6
    }

    pub const fn to_gray4(self) -> u8 {
        self.luma8() >> 4
    }
}

/// 16-entry RGB444 palette matching Display ABI 1.1 (`PALETTE_BYTES = 32`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette16 {
    pub entries: [u16; 16],
}

impl Palette16 {
    /// Default KAGURA-HD / retro high-contrast 16-color RGB444 palette.
    pub const DEFAULT: Self = Self {
        entries: [
            0x000, // 0: Black
            0x008, // 1: Navy
            0x0A0, // 2: Green
            0x088, // 3: Teal
            0xC22, // 4: Red
            0x444, // 5: Dark Gray
            0x840, // 6: Brown
            0x888, // 7: Gray
            0x226, // 8: Deep Blue
            0x29F, // 9: Sky Blue
            0xBBB, // 10: Light Gray
            0xFA2, // 11: Amber
            0xF55, // 12: Coral
            0xC4C, // 13: Magenta
            0xFF4, // 14: Yellow
            0xFFF, // 15: White
        ],
    };

    pub fn to_wire_bytes(&self) -> [u8; PALETTE_BYTES] {
        let mut out = [0u8; PALETTE_BYTES];
        for (i, &w) in self.entries.iter().enumerate() {
            let b = (w & 0x0FFF).to_le_bytes();
            out[i * 2] = b[0];
            out[i * 2 + 1] = b[1];
        }
        out
    }

    pub fn from_wire_bytes(bytes: &[u8; PALETTE_BYTES]) -> Self {
        let mut entries = [0u16; 16];
        for (i, dst) in entries.iter_mut().enumerate() {
            *dst = u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]) & 0x0FFF;
        }
        Self { entries }
    }

    pub const fn rgb444_to_rgb565(rgb444: u16) -> u16 {
        let r4 = (rgb444 >> 8) & 0x0F;
        let g4 = (rgb444 >> 4) & 0x0F;
        let b4 = rgb444 & 0x0F;
        let r5 = (r4 << 1) | (r4 >> 3);
        let g6 = (g4 << 2) | (g4 >> 2);
        let b5 = (b4 << 1) | (b4 >> 3);
        (r5 << 11) | (g6 << 5) | b5
    }

    pub const fn rgb565_at(&self, index: u8) -> u16 {
        Self::rgb444_to_rgb565(self.entries[(index & 0x0F) as usize])
    }
}

/// Compute exact packed row stride in bytes for `width` pixels in `format`.
pub const fn row_stride_bytes(format: Format, width: u16) -> usize {
    let bits = (width as usize) * (format.bits() as usize);
    bits.div_ceil(8)
}

/// Compute maximum band height (in rows) that fits in `max_bytes` (<= 640 B).
pub const fn max_band_height(format: Format, width: u16, max_bytes: usize) -> u16 {
    let stride = row_stride_bytes(format, width);
    if stride == 0 {
        return 0;
    }
    let cap = if max_bytes > MAX_TRANSFER {
        MAX_TRANSFER
    } else {
        max_bytes
    };
    let rows = cap / stride;
    if rows > u16::MAX as usize {
        u16::MAX
    } else {
        rows as u16
    }
}

/// Caller-owned pixel buffer supporting all LittleDOʳS pixel formats.
pub struct PixelBuffer<'a> {
    bytes: &'a mut [u8],
    format: Format,
    width: u16,
    height: u16,
    stride: usize,
    clip: Rect,
    transform: Transform2D,
}

impl<'a> PixelBuffer<'a> {
    pub fn new(
        bytes: &'a mut [u8],
        format: Format,
        width: u16,
        height: u16,
    ) -> Result<Self, i32> {
        if width == 0 || height == 0 || matches!(format, Format::AsciiCell) {
            return Err(INVALID);
        }
        let stride = row_stride_bytes(format, width);
        let needed = stride.checked_mul(height as usize).ok_or(INVALID)?;
        let slice = bytes.get_mut(..needed).ok_or(INVALID)?;
        Ok(Self {
            bytes: slice,
            format,
            width,
            height,
            stride,
            clip: Rect::new(0, 0, width as i16, height as i16),
            transform: Transform2D::IDENTITY,
        })
    }

    pub const fn format(&self) -> Format {
        self.format
    }

    pub const fn width(&self) -> u16 {
        self.width
    }

    pub const fn height(&self) -> u16 {
        self.height
    }

    pub const fn stride(&self) -> usize {
        self.stride
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.bytes
    }

    pub fn set_clip(&mut self, rect: Rect) {
        let bounds = Rect::new(0, 0, self.width as i16, self.height as i16);
        self.clip = rect.intersect(bounds);
    }

    pub fn reset_clip(&mut self) {
        self.clip = Rect::new(0, 0, self.width as i16, self.height as i16);
    }

    pub const fn clip(&self) -> Rect {
        self.clip
    }

    pub fn set_transform(&mut self, transform: Transform2D) {
        self.transform = transform;
    }

    pub const fn transform(&self) -> Transform2D {
        self.transform
    }

    pub fn clear(&mut self, color: Color) {
        let r = Rect::new(0, 0, self.width as i16, self.height as i16);
        let old_clip = self.clip;
        let old_tf = self.transform;
        self.clip = r;
        self.transform = Transform2D::IDENTITY;
        self.fill_rect(r, color);
        self.clip = old_clip;
        self.transform = old_tf;
    }

    #[inline]
    pub fn set_pixel(&mut self, x: i16, y: i16, color: Color) {
        let (tx, ty) = self.transform.apply_xy(x, y);
        if tx < self.clip.x as i32
            || tx >= self.clip.right()
            || ty < self.clip.y as i32
            || ty >= self.clip.bottom()
        {
            return;
        }
        self.set_pixel_raw(tx as u16, ty as u16, color);
    }

    #[inline]
    fn set_pixel_raw(&mut self, x: u16, y: u16, color: Color) {
        let row_off = (y as usize) * self.stride;
        match self.format {
            Format::Mono1 => {
                let idx = row_off + (x as usize) / 8;
                let mask = 0x80u8 >> (x % 8);
                if let Some(b) = self.bytes.get_mut(idx) {
                    if color.to_mono1() != 0 {
                        *b |= mask;
                    } else {
                        *b &= !mask;
                    }
                }
            }
            Format::Gray2 => {
                let idx = row_off + (x as usize) / 4;
                let shift = 6 - (x % 4) * 2;
                let mask = 0x03u8 << shift;
                let val = (color.to_gray2() & 0x03) << shift;
                if let Some(b) = self.bytes.get_mut(idx) {
                    *b = (*b & !mask) | val;
                }
            }
            Format::Gray4 => {
                let idx = row_off + (x as usize) / 2;
                let v = color.to_gray4() & 0x0F;
                if let Some(b) = self.bytes.get_mut(idx) {
                    if x % 2 == 0 {
                        *b = (*b & 0x0F) | (v << 4);
                    } else {
                        *b = (*b & 0xF0) | v;
                    }
                }
            }
            Format::Index4 => {
                // High nibble first per Display ABI 1.0 spec.
                let idx = row_off + (x as usize) / 2;
                let v = color.index4 & 0x0F;
                if let Some(b) = self.bytes.get_mut(idx) {
                    if x % 2 == 0 {
                        *b = (*b & 0x0F) | (v << 4);
                    } else {
                        *b = (*b & 0xF0) | v;
                    }
                }
            }
            Format::Rgb565 => {
                let idx = row_off + (x as usize) * 2;
                let le = color.rgb565.to_le_bytes();
                if let Some(pair) = self.bytes.get_mut(idx..idx + 2) {
                    pair[0] = le[0];
                    pair[1] = le[1];
                }
            }
            Format::AsciiCell => {}
        }
    }

    /// The visible part of the row span `[x, x + w)` at row `y` (transform and
    /// clip applied) as RGB565 little-endian bytes, with the source column it
    /// starts at. `None` when nothing is visible or the format differs.
    /// For app painters that blend; plain fills should use `fill_rect`.
    pub fn span565_mut(&mut self, x: i16, y: i16, w: i16) -> Option<(i16, &mut [u8])> {
        let r = self.transform.apply_rect(Rect::new(x, y, w, 1)).intersect(self.clip);
        if r.is_empty() || self.format != Format::Rgb565 {
            return None;
        }
        let skipped = i32::from(r.x) - self.transform.apply_xy(x, y).0;
        let at = r.y as usize * self.stride + r.x as usize * 2;
        let span = self.bytes.get_mut(at..at + r.w as usize * 2)?;
        Some((x + skipped as i16, span))
    }

    pub fn get_pixel_raw(&self, x: u16, y: u16) -> u16 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        let row_off = (y as usize) * self.stride;
        match self.format {
            Format::Mono1 => {
                let idx = row_off + (x as usize) / 8;
                let mask = 0x80u8 >> (x % 8);
                self.bytes
                    .get(idx)
                    .map_or(0, |&b| u16::from((b & mask) != 0))
            }
            Format::Gray2 => {
                let idx = row_off + (x as usize) / 4;
                let shift = 6 - (x % 4) * 2;
                self.bytes
                    .get(idx)
                    .map_or(0, |&b| u16::from((b >> shift) & 0x03))
            }
            Format::Gray4 | Format::Index4 => {
                let idx = row_off + (x as usize) / 2;
                self.bytes.get(idx).map_or(0, |&b| {
                    u16::from(if x % 2 == 0 { (b >> 4) & 0x0F } else { b & 0x0F })
                })
            }
            Format::Rgb565 => {
                let idx = row_off + (x as usize) * 2;
                self.bytes
                    .get(idx..idx + 2)
                    .map_or(0, |p| u16::from_le_bytes([p[0], p[1]]))
            }
            Format::AsciiCell => 0,
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let tr = self.transform.apply_rect(rect).intersect(self.clip);
        if tr.is_empty() {
            return;
        }
        let x0 = tr.x as u16;
        let x1 = tr.right() as u16;
        let y0 = tr.y as u16;
        let y1 = tr.bottom() as u16;
        if self.format == Format::Rgb565 {
            // Contiguous RGB565 span writes: one bounds check per row.
            let le = color.rgb565.to_le_bytes();
            for y in y0..y1 {
                let off = (y as usize) * self.stride;
                let Some(span) = self.bytes.get_mut(off + x0 as usize * 2..off + x1 as usize * 2) else {
                    break;
                };
                for pair in span.chunks_exact_mut(2) {
                    pair[0] = le[0];
                    pair[1] = le[1];
                }
            }
            return;
        }
        for y in y0..y1 {
            for x in x0..x1 {
                self.set_pixel_raw(x, y, color);
            }
        }
    }

    pub fn draw_border(&mut self, rect: Rect, thickness: i16, color: Color) {
        if rect.is_empty() || thickness <= 0 {
            return;
        }
        let t = thickness.min(rect.w / 2 + 1).min(rect.h / 2 + 1);
        // Top
        self.fill_rect(Rect::new(rect.x, rect.y, rect.w, t), color);
        // Bottom
        self.fill_rect(Rect::new(rect.x, rect.y.saturating_add(rect.h - t), rect.w, t), color);
        // Left
        self.fill_rect(Rect::new(rect.x, rect.y, t, rect.h), color);
        // Right
        self.fill_rect(Rect::new(rect.x.saturating_add(rect.w - t), rect.y, t, rect.h), color);
    }

    pub fn draw_hline(&mut self, x: i16, y: i16, len: i16, color: Color) {
        self.fill_rect(Rect::new(x, y, len, 1), color);
    }

    pub fn draw_vline(&mut self, x: i16, y: i16, len: i16, color: Color) {
        self.fill_rect(Rect::new(x, y, 1, len), color);
    }

    /// Integer Bresenham line drawing (panic-free, bounded steps).
    pub fn draw_line(&mut self, x0: i16, y0: i16, x1: i16, y1: i16, color: Color) {
        let mut cx = x0 as i32;
        let mut cy = y0 as i32;
        let ex = x1 as i32;
        let ey = y1 as i32;
        let dx = (ex - cx).abs();
        let sx = if cx < ex { 1 } else { -1 };
        let dy = -(ey - cy).abs();
        let sy = if cy < ey { 1 } else { -1 };
        let mut err = dx + dy;
        let max_steps = (dx - dy).min(4096);
        for _ in 0..=max_steps {
            if cx >= i16::MIN as i32
                && cx <= i16::MAX as i32
                && cy >= i16::MIN as i32
                && cy <= i16::MAX as i32
            {
                self.set_pixel(cx as i16, cy as i16, color);
            }
            if cx == ex && cy == ey {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                cx += sx;
            }
            if e2 <= dx {
                err += dx;
                cy += sy;
            }
        }
    }

    /// Blit a 1bpp MSB-first bitmap (e.g. glyph or icon) with optional background fill.
    pub fn draw_bitmap_1bpp(
        &mut self,
        x: i16,
        y: i16,
        width: u8,
        height: u8,
        rows: &[u8],
        fg: Color,
        bg: Option<Color>,
    ) {
        let row_bytes = (width as usize).div_ceil(8);
        if row_bytes == 0 {
            return;
        }
        // Clip once: visible source columns [sx0, sx1) and rows [sy0, sy1).
        // Matches the per-pixel path, which saturates x + dx at i16::MAX.
        let (ox, oy) = self.transform.apply_xy(x, y);
        let c = self.clip;
        let sx0 = (c.x as i32 - ox).max(0);
        let sx1 = (c.right() - ox).min(width as i32);
        let sy0 = (c.y as i32 - oy).max(0);
        let sy1 = (c.bottom() - oy).min(height as i32);
        let saturates = x as i32 + width as i32 > i16::MAX as i32
            || y as i32 + height as i32 > i16::MAX as i32;
        if saturates {
            return self.draw_bitmap_1bpp_slow(x, y, width, height, rows, fg, bg);
        }
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }
        let fg_le = fg.rgb565.to_le_bytes();
        let bg_le = bg.map(|b| b.rgb565.to_le_bytes());
        for dy in sy0 as usize..sy1 as usize {
            let start = dy * row_bytes;
            let Some(row) = rows.get(start..start + row_bytes) else {
                break;
            };
            let py = (oy + dy as i32) as u16;
            if self.format == Format::Rgb565 {
                let off = py as usize * self.stride + (ox + sx0) as usize * 2;
                let Some(span) = self.bytes.get_mut(off..off + (sx1 - sx0) as usize * 2) else {
                    break;
                };
                let mut dx = sx0 as usize;
                for pair in span.chunks_exact_mut(2) {
                    let byte = row[dx >> 3];
                    if byte & (0x80 >> (dx & 7)) != 0 {
                        pair[0] = fg_le[0];
                        pair[1] = fg_le[1];
                    } else if let Some(b) = bg_le {
                        pair[0] = b[0];
                        pair[1] = b[1];
                    }
                    dx += 1;
                }
            } else {
                for dx in sx0 as usize..sx1 as usize {
                    let px = (ox + dx as i32) as u16;
                    if row[dx >> 3] & (0x80 >> (dx & 7)) != 0 {
                        self.set_pixel_raw(px, py, fg);
                    } else if let Some(bgc) = bg {
                        self.set_pixel_raw(px, py, bgc);
                    }
                }
            }
        }
    }

    /// Reference per-pixel path, kept for coordinates that saturate i16.
    #[allow(clippy::too_many_arguments)]
    fn draw_bitmap_1bpp_slow(
        &mut self,
        x: i16,
        y: i16,
        width: u8,
        height: u8,
        rows: &[u8],
        fg: Color,
        bg: Option<Color>,
    ) {
        let row_bytes = (width as usize).div_ceil(8);
        for dy in 0..height as usize {
            let start = dy * row_bytes;
            let Some(row) = rows.get(start..start + row_bytes) else {
                break;
            };
            let py = y.saturating_add(dy as i16);
            for dx in 0..width as usize {
                let Some(&byte) = row.get(dx / 8) else {
                    break;
                };
                let on = (byte & (0x80 >> (dx % 8))) != 0;
                if on {
                    self.set_pixel(x.saturating_add(dx as i16), py, fg);
                } else if let Some(bgc) = bg {
                    self.set_pixel(x.saturating_add(dx as i16), py, bgc);
                }
            }
        }
    }
}

/// Fixed-capacity dirty rectangle list with <= 25% union-waste coalescing.
#[derive(Clone, Debug)]
pub struct DirtyList<const N: usize> {
    rects: [Rect; N],
    len: usize,
    x_align: u8,
    viewport: Rect,
}

impl<const N: usize> DirtyList<N> {
    pub const fn new(width: u16, height: u16, x_align: u8) -> Self {
        Self {
            rects: [Rect::EMPTY; N],
            len: 0,
            x_align,
            viewport: Rect::new(0, 0, width as i16, height as i16),
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub fn as_slice(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Remove and return the oldest rectangle (FIFO order is kept).
    pub fn take_first(&mut self) -> Option<Rect> {
        if self.len == 0 {
            return None;
        }
        let first = self.rects[0];
        self.rects.copy_within(1..self.len, 0);
        self.len -= 1;
        Some(first)
    }

    pub fn mark_all(&mut self) {
        self.len = 0;
        if let Some(first) = self.rects.get_mut(0)
            && !self.viewport.is_empty()
        {
            *first = self.viewport;
            self.len = 1;
        }
    }

    pub fn push(&mut self, rect: Rect) {
        let clamped = rect
            .intersect(self.viewport)
            .align_x(self.x_align, self.viewport.w.max(0) as u16);
        if clamped.is_empty() || N == 0 {
            return;
        }
        // Try merging with existing rect if union waste <= 25%.
        for slot in self.rects.iter_mut().take(self.len) {
            let u = slot.union(clamped);
            let sum = slot.area() + clamped.area();
            if u.area() * 4 <= sum * 5 {
                *slot = u;
                return;
            }
        }
        if let Some(slot) = self.rects.get_mut(self.len) {
            *slot = clamped;
            self.len += 1;
            return;
        }
        // Overflow: merge into the slot with smallest union area increase.
        let mut best_idx = 0;
        let mut best_waste = i32::MAX;
        for (i, slot) in self.rects.iter().take(self.len).enumerate() {
            let waste = slot.union(clamped).area() - slot.area();
            if waste < best_waste {
                best_waste = waste;
                best_idx = i;
            }
        }
        if let Some(slot) = self.rects.get_mut(best_idx) {
            *slot = slot.union(clamped);
        }
    }
}

/// Compact dirty tile bitset (32x8 px tiles, matching Research-02).
#[derive(Clone, Debug)]
pub struct DirtyTiles<const WORDS: usize> {
    bits: [u32; WORDS],
    cols: u16,
    rows: u16,
}

impl<const WORDS: usize> DirtyTiles<WORDS> {
    pub const TILE_W: u16 = 32;
    pub const TILE_H: u16 = 8;

    pub const fn new(width: u16, height: u16) -> Self {
        Self {
            bits: [0; WORDS],
            cols: width.div_ceil(Self::TILE_W),
            rows: height.div_ceil(Self::TILE_H),
        }
    }

    pub fn clear(&mut self) {
        self.bits.fill(0);
    }

    pub fn mark_rect(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let c0 = (r.x.max(0) as u16) / Self::TILE_W;
        let c1 = ((r.right().max(0) as u16).saturating_sub(1) / Self::TILE_W).min(self.cols.saturating_sub(1));
        let r0 = (r.y.max(0) as u16) / Self::TILE_H;
        let r1 = ((r.bottom().max(0) as u16).saturating_sub(1) / Self::TILE_H).min(self.rows.saturating_sub(1));
        for row in r0..=r1 {
            for col in c0..=c1 {
                let idx = (row as usize) * (self.cols as usize) + (col as usize);
                if let Some(word) = self.bits.get_mut(idx / 32) {
                    *word |= 1u32 << (idx % 32);
                }
            }
        }
    }

    pub fn is_dirty(&self, col: u16, row: u16) -> bool {
        let idx = (row as usize) * (self.cols as usize) + (col as usize);
        self.bits
            .get(idx / 32)
            .is_some_and(|&w| (w & (1u32 << (idx % 32))) != 0)
    }

    pub fn dirty_count(&self) -> u32 {
        let mut total = 0u32;
        for &w in &self.bits {
            total += w.count_ones();
        }
        total
    }
}

/// Display ABI 1.0/1.1 sink trait enforcing `MAX_TRANSFER = 640 B`, Fence,
/// Cancel, STOP, and Generation ownership.
pub trait DisplaySink {
    fn caps(&self) -> Caps;
    fn handle(&self) -> Handle;
    fn transfer(&mut self, rect: DisplayRect, stride: u32, payload: &[u8]) -> Result<Fence, i32>;
    fn present(&mut self, rect: DisplayRect) -> Result<Fence, i32>;
    fn poll(&mut self, fence: Fence) -> Result<Option<Outcome>, i32>;
    fn cancel(&mut self, fence: Fence) -> Result<(), i32>;
    fn stop(&mut self) -> Result<(), i32>;
    fn set_palette(&mut self, _palette: &Palette16) -> Result<Fence, i32> {
        Err(UNSUPPORTED)
    }
    /// APP-7: bytes the sink wants free in front of the payload so it can
    /// send the band without copying it (0 = no in-place path).
    fn header_room(&self) -> usize {
        0
    }
    /// Send `packet[header_room()..]` as the payload; a sink with header room
    /// writes its request header into `packet[..header_room()]` in place.
    fn transfer_in_place(&mut self, rect: DisplayRect, stride: u32, packet: &mut [u8]) -> Result<Fence, i32> {
        let payload = packet.get(self.header_room()..).ok_or(INVALID)?;
        self.transfer(rect, stride, payload)
    }
}

/// Bounded descriptor for a scheduled `<= 640 B` transfer band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferItem {
    pub rect: DisplayRect,
    pub stride: u32,
    pub byte_len: u16,
}

/// Explicit state machine tracking Display ABI Fence, Cancel, STOP, and Generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FenceState {
    Idle,
    InFlight(Fence),
    Cancelling(Fence),
    Stopped,
    Faulted(i32),
}

/// Bounded transfer queue guaranteeing every submitted chunk obeys `MAX_TRANSFER = 640 B`.
pub struct TransferQueue<const N: usize> {
    items: [Option<TransferItem>; N],
    head: usize,
    tail: usize,
    len: usize,
    state: FenceState,
    expected_generation: u32,
    stop_turns: u8,
    pub stats_chunks: u32,
    pub stats_bytes: u32,
}

impl<const N: usize> TransferQueue<N> {
    pub const MAX_STOP_TURNS: u8 = 4;

    pub const fn new(generation: u32) -> Self {
        Self {
            items: [None; N],
            head: 0,
            tail: 0,
            len: 0,
            state: FenceState::Idle,
            expected_generation: generation,
            stop_turns: 0,
            stats_chunks: 0,
            stats_bytes: 0,
        }
    }

    pub const fn state(&self) -> FenceState {
        self.state
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn enqueue(&mut self, caps: Caps, rect: DisplayRect, stride: u32) -> Result<(), i32> {
        if self.state == FenceState::Stopped {
            return Err(INVALID);
        }
        let byte_len = caps.layout(caps.format, rect, stride)?;
        if byte_len > MAX_TRANSFER || self.len >= N {
            return Err(if byte_len > MAX_TRANSFER {
                INVALID
            } else {
                NO_RESOURCE
            });
        }
        self.items[self.tail] = Some(TransferItem {
            rect,
            stride,
            byte_len: byte_len as u16,
        });
        self.tail = (self.tail + 1) % N;
        self.len += 1;
        Ok(())
    }

    pub fn pop(&mut self) -> Option<TransferItem> {
        if self.len == 0 {
            return None;
        }
        let item = self.items[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        item
    }

    pub fn validate_fence(&self, fence: Fence) -> Result<(), i32> {
        if fence.handle.generation != self.expected_generation || fence.handle.generation == 0 {
            return Err(INVALID);
        }
        Ok(())
    }

    pub fn track_fence(&mut self, fence: Fence) -> Result<(), i32> {
        self.validate_fence(fence)?;
        self.state = FenceState::InFlight(fence);
        Ok(())
    }

    pub fn poll_active<S: DisplaySink>(&mut self, sink: &mut S) -> Result<Option<Outcome>, i32> {
        let fence = match self.state {
            FenceState::InFlight(f) | FenceState::Cancelling(f) => f,
            FenceState::Idle | FenceState::Stopped => return Ok(None),
            FenceState::Faulted(e) => return Err(e),
        };
        self.validate_fence(fence)?;
        match sink.poll(fence) {
            Ok(None) => Ok(None),
            Ok(Some(Outcome::Complete)) => {
                self.state = FenceState::Idle;
                Ok(Some(Outcome::Complete))
            }
            Ok(Some(Outcome::Cancelled)) => {
                self.state = FenceState::Idle;
                Ok(Some(Outcome::Cancelled))
            }
            Ok(Some(Outcome::Failed)) => {
                self.state = FenceState::Faulted(littledors_sdk::IO);
                Ok(Some(Outcome::Failed))
            }
            Err(e) => {
                self.state = FenceState::Faulted(e);
                Err(e)
            }
        }
    }

    pub fn cancel_active<S: DisplaySink>(&mut self, sink: &mut S) -> Result<(), i32> {
        if let FenceState::InFlight(f) = self.state {
            self.validate_fence(f)?;
            sink.cancel(f)?;
            self.state = FenceState::Cancelling(f);
        }
        self.clear_queue();
        Ok(())
    }

    /// Bounded cooperative STOP (at most `MAX_STOP_TURNS = 4` turns).
    pub fn cooperative_stop<S: DisplaySink>(&mut self, sink: &mut S) -> Result<bool, i32> {
        self.clear_queue();
        match sink.stop() {
            Ok(()) => {
                self.state = FenceState::Stopped;
                Ok(true)
            }
            Err(BUSY) => {
                self.stop_turns = self.stop_turns.saturating_add(1);
                if self.stop_turns >= Self::MAX_STOP_TURNS {
                    self.state = FenceState::Faulted(BUSY);
                    Err(BUSY)
                } else {
                    Ok(false)
                }
            }
            Err(e) => {
                self.state = FenceState::Faulted(e);
                Err(e)
            }
        }
    }

    fn clear_queue(&mut self) {
        for slot in &mut self.items {
            *slot = None;
        }
        self.head = 0;
        self.tail = 0;
        self.len = 0;
    }
}

/// Render a dirty rectangle into a caller-owned band buffer (<= `MAX_TRANSFER`
/// 640 B per chunk), streaming row-bands to `DisplaySink` and calling `present`.
pub fn stream_dirty_rect<S, F>(
    sink: &mut S,
    dirty: Rect,
    band_buf: &mut [u8],
    mut draw_band: F,
) -> Result<(u32, u32), i32>
where
    S: DisplaySink,
    F: FnMut(&mut PixelBuffer<'_>, Rect),
{
    let caps = sink.caps();
    let Some(drect) = dirty.to_display_rect() else {
        return Ok((0, 0));
    };
    caps.check(drect)?;

    let effective_max = band_buf
        .len()
        .min(caps.max_bytes as usize)
        .min(MAX_TRANSFER);
    let stride = row_stride_bytes(caps.format, drect.width);
    if stride == 0 {
        return Err(INVALID);
    }

    // If a single row exceeds effective_max (e.g., wide RGB565 > 320 px), split horizontally into tiles!
    let max_tile_w = if stride <= effective_max {
        drect.width
    } else {
        let pixels_per_chunk = (effective_max * 8) / (caps.format.bits() as usize);
        let aligned = (pixels_per_chunk / 8).max(1) * 8;
        (aligned as u16).min(drect.width)
    };

    let mut chunks = 0u32;
    let mut total_bytes = 0u32;

    let mut tile_x = drect.x;
    while tile_x < drect.x + drect.width {
        let tw = max_tile_w.min(drect.x + drect.width - tile_x);
        let tile_stride = row_stride_bytes(caps.format, tw);
        let band_h = max_band_height(caps.format, tw, effective_max);
        if band_h == 0 {
            return Err(INVALID);
        }

        let mut cur_y = drect.y;
        while cur_y < drect.y + drect.height {
            let bh = band_h.min(drect.y + drect.height - cur_y);
            let sub = DisplayRect {
                x: tile_x,
                y: cur_y,
                width: tw,
                height: bh,
            };
            let byte_len = tile_stride * (bh as usize);
            debug_assert!(byte_len <= MAX_TRANSFER);

            let Some(band_slice) = band_buf.get_mut(..byte_len) else {
                return Err(INVALID);
            };
            let mut pb = PixelBuffer::new(band_slice, caps.format, tw, bh)?;
            // Translate drawing coordinates so widgets draw in screen space!
            pb.set_transform(Transform2D::translate(-(tile_x as i16), -(cur_y as i16)));
            draw_band(&mut pb, Rect::new(tile_x as i16, cur_y as i16, tw as i16, bh as i16));

            let fence = sink.transfer(sub, tile_stride as u32, pb.as_bytes())?;
            // Poll bounded until transfer completes (in async loop, caller can yield).
            loop {
                match sink.poll(fence)? {
                    None => continue,
                    Some(Outcome::Complete) => break,
                    Some(Outcome::Cancelled) => return Err(display::CANCEL as i32),
                    Some(Outcome::Failed) => return Err(littledors_sdk::IO),
                }
            }
            chunks = chunks.saturating_add(1);
            total_bytes = total_bytes.saturating_add(byte_len as u32);
            cur_y = cur_y.saturating_add(bh);
        }
        tile_x = tile_x.saturating_add(tw);
    }

    let present_rect = if caps.partial {
        drect
    } else {
        DisplayRect {
            x: 0,
            y: 0,
            width: caps.width,
            height: caps.height,
        }
    };
    let pfence = sink.present(present_rect)?;
    loop {
        match sink.poll(pfence)? {
            None => continue,
            Some(Outcome::Complete) => break,
            Some(Outcome::Cancelled) => return Err(display::CANCEL as i32),
            Some(Outcome::Failed) => return Err(littledors_sdk::IO),
        }
    }
    Ok((chunks, total_bytes))
}

/// Build a Display ABI 1.0 header for external C/Rust SDK interop verification.
pub fn encode_transfer_header(
    generation: u32,
    ticket: u32,
    rect: DisplayRect,
    stride: u32,
) -> [u8; display::HEADER] {
    display::header(
        display::TRANSFER,
        0,
        generation,
        ticket,
        rect,
        stride,
    )
}

/// Outcome of one [`BandPresenter::step`]: at most one Display operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentStep {
    /// Nothing dirty and nothing in flight.
    Idle,
    /// A fence is still pending; try again next turn.
    Waiting,
    /// One band (`<= MAX_TRANSFER` bytes) was handed to the sink.
    Transferred,
    /// The finished region was presented.
    Presented,
}

/// APP-1 additive extension: non-blocking counterpart of [`stream_dirty_rect`].
///
/// A foreground XAP may keep one fenced Display operation outstanding and
/// must return between turns, so this issues at most one TRANSFER, PRESENT or
/// POLL per call. It generalises the per-turn painter that Littwren's
/// PicoCalc adapter already uses, so native XAPs and Littwren share it.
#[derive(Clone, Copy, Debug, Default)]
pub struct BandPresenter {
    region: Option<DisplayRect>,
    row: u16,
    fence: Option<Fence>,
    region_sent: bool,
    /// Rows of the region in the buffer: first, and one past the last.
    strip: (u16, u16),
    pub transfers: u32,
    pub presents: u32,
    /// Bands rendered but not sent because the panel already shows them.
    pub skipped: u32,
    /// Pixels carried by TRANSFER operations (draw volume).
    pub pixels: u64,
    /// Pixels rendered into bands, sent or not (CPU cost).
    pub rendered: u64,
}

impl BandPresenter {
    pub const fn new() -> Self {
        Self { region: None, row: 0, fence: None, region_sent: false, strip: (0, 0), transfers: 0, presents: 0, skipped: 0, pixels: 0, rendered: 0 }
    }

    /// True while a region is being sent or a fence is pending.
    pub const fn busy(&self) -> bool {
        self.region.is_some() || self.fence.is_some()
    }

    /// Forget in-flight state after STOP, lease revocation or a sink failure.
    pub fn reset(&mut self) {
        self.region = None;
        self.row = 0;
        self.fence = None;
        self.region_sent = false;
        self.strip = (0, 0);
    }

    pub fn step<S, F, const N: usize>(
        &mut self,
        sink: &mut S,
        dirty: &mut DirtyList<N>,
        band_buf: &mut [u8],
        draw_band: F,
    ) -> Result<PresentStep, i32>
    where
        S: DisplaySink,
        F: FnMut(&mut PixelBuffer<'_>, Rect),
    {
        self.step_cached(sink, dirty, band_buf, &mut [], draw_band)
    }

    /// Like [`step`](Self::step), with a caller-owned table of band hashes
    /// indexed by screen row (`hashes.len()` = panel height, 0 = unknown).
    /// A full-width band whose pixels match what was last sent is skipped
    /// without a Display operation, so apps may simply mark a large region
    /// dirty. Clear the table whenever panel contents become unknown.
    pub fn step_cached<S, F, const N: usize>(
        &mut self,
        sink: &mut S,
        dirty: &mut DirtyList<N>,
        band_buf: &mut [u8],
        hashes: &mut [u32],
        mut draw_band: F,
    ) -> Result<PresentStep, i32>
    where
        S: DisplaySink,
        F: FnMut(&mut PixelBuffer<'_>, Rect),
    {
        if let Some(fence) = self.fence {
            match sink.poll(fence)? {
                None => return Ok(PresentStep::Waiting),
                Some(Outcome::Complete) => self.fence = None,
                Some(Outcome::Cancelled) => {
                    self.reset();
                    return Err(display::CANCEL as i32);
                }
                Some(Outcome::Failed) => {
                    self.reset();
                    return Err(littledors_sdk::IO);
                }
            }
        }
        if self.region.is_none() {
            // One region per frame when the bounding box wastes <= 25 % (the
            // DirtyList merge rule); otherwise far-apart rectangles (two icon
            // cells, say) are presented one by one instead of their union.
            let rects = dirty.as_slice();
            let Some(union) = rects.iter().copied().reduce(Rect::union) else {
                return Ok(PresentStep::Idle);
            };
            let sum: i32 = rects.iter().map(|r| r.area()).sum();
            let region = if union.area() * 4 <= sum * 5 {
                dirty.clear();
                union
            } else {
                dirty.take_first().unwrap_or(union)
            };
            let Some(drect) = region.to_display_rect() else {
                return Ok(PresentStep::Idle);
            };
            self.region = Some(drect);
            self.row = 0;
            self.region_sent = false;
            self.strip = (0, 0);
        }
        let Some(region) = self.region else {
            return Err(INVALID);
        };
        let caps = sink.caps();
        if self.row >= region.height {
            if !self.region_sent {
                self.region = None;
                return Ok(PresentStep::Idle);
            }
            let present = if caps.partial {
                region
            } else {
                DisplayRect { x: 0, y: 0, width: caps.width, height: caps.height }
            };
            self.fence = Some(sink.present(present)?);
            self.region = None;
            self.presents = self.presents.saturating_add(1);
            return Ok(PresentStep::Presented);
        }
        let room = sink.header_room();
        let limit = band_buf.len().saturating_sub(room).min(caps.max_bytes as usize).min(MAX_TRANSFER);
        let stride = row_stride_bytes(caps.format, region.width);
        if stride == 0 || stride > limit {
            // Full-width rows always fit 640 B on the supported panels; wider
            // regions are a caller error rather than something to split here.
            self.reset();
            return Err(INVALID);
        }
        let cache = region.x == 0 && region.width == caps.width && hashes.len() >= usize::from(caps.height);
        let mut sent_any = false;
        while self.row < region.height {
            if self.row >= self.strip.1 {
                // Drawing one row costs the app nearly as much as drawing
                // several, so render as many as the buffer holds. They go out
                // in the same transfers as with a buffer of one band. If the
                // app changes meanwhile it marks what changed, as it has to
                // for the rows already sent.
                let held = band_buf.len().saturating_sub(room) / stride;
                let rows = u16::try_from(held).unwrap_or(u16::MAX).min(region.height - self.row);
                let top = region.y + self.row;
                let slice = band_buf.get_mut(room..room + stride * usize::from(rows)).ok_or(INVALID)?;
                let mut pb = PixelBuffer::new(slice, caps.format, region.width, rows)?;
                pb.set_transform(Transform2D::translate(-(region.x as i16), -(top as i16)));
                draw_band(&mut pb, Rect::new(region.x as i16, top as i16, region.width as i16, rows as i16));
                self.rendered = self.rendered.saturating_add(u64::from(region.width) * u64::from(rows));
                self.strip = (self.row, self.row + rows);
            }
            let rows = ((limit / stride) as u16).min(self.strip.1 - self.row);
            let rect = DisplayRect { x: region.x, y: region.y + self.row, width: region.width, height: rows };
            let bytes = stride * usize::from(rows);
            // The header of a band goes over the end of the one before it.
            let at = stride * usize::from(self.row - self.strip.0);
            self.row += rows;
            if cache {
                // FNV-1a over the band, tagged with its height (never 0).
                let mut h: u32 = 0x811c_9dc5 ^ u32::from(rows);
                for &b in band_buf.get(at + room..at + room + bytes).ok_or(INVALID)? {
                    h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
                }
                let h = h.max(1);
                let y = usize::from(rect.y);
                if hashes[y] == h {
                    self.skipped = self.skipped.saturating_add(1);
                    continue;
                }
                // Bands of other alignments that overlap this one are now stale.
                let max_rows = limit / stride;
                let lo = y.saturating_sub(max_rows.saturating_sub(1));
                let hi = (y + usize::from(rows)).min(hashes.len());
                hashes[lo..hi].fill(0);
                hashes[y] = h;
            } else if !hashes.is_empty() {
                // A partial-width transfer changes rows the table describes:
                // forget them (and bands starting above that overlap them).
                let y = usize::from(rect.y);
                let max_rows = limit / row_stride_bytes(caps.format, caps.width).max(1);
                let lo = y.saturating_sub(max_rows.saturating_sub(1)).min(hashes.len());
                let hi = (y + usize::from(rows)).min(hashes.len());
                hashes[lo..hi].fill(0);
            }
            let packet = band_buf.get_mut(at..at + room + bytes).ok_or(INVALID)?;
            self.fence = Some(sink.transfer_in_place(rect, stride as u32, packet)?);
            self.transfers = self.transfers.saturating_add(1);
            self.pixels = self.pixels.saturating_add(u64::from(rect.width) * u64::from(rows));
            sent_any = true;
            self.region_sent = true;
            break;
        }
        if sent_any {
            return Ok(PresentStep::Transferred);
        }
        // Every remaining band was unchanged: finish the region in this call.
        if !self.region_sent {
            self.region = None;
            return Ok(PresentStep::Idle);
        }
        let present = if caps.partial { region } else { DisplayRect { x: 0, y: 0, width: caps.width, height: caps.height } };
        self.fence = Some(sink.present(present)?);
        self.region = None;
        self.presents = self.presents.saturating_add(1);
        Ok(PresentStep::Presented)
    }
}

#[cfg(test)]
mod fast_path_tests {
    use super::*;

    fn reference_fill(buf: &mut PixelBuffer<'_>, rect: Rect, color: Color) {
        for y in rect.y..rect.y.saturating_add(rect.h) {
            for x in rect.x..rect.x.saturating_add(rect.w) {
                buf.set_pixel(x, y, color);
            }
        }
    }

    #[test]
    fn bitmap_and_fill_match_per_pixel_reference() {
        let glyph: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_mul(0x5D) ^ 0xA6);
        let fg = Color::from_rgb565(0xF81F);
        let bg = Color::from_rgb565(0x07E0);
        let clips = [
            Rect::new(0, 0, 37, 21),
            Rect::new(3, 2, 9, 11),
            Rect::new(30, 15, 20, 20),
        ];
        let positions = [(-7i16, -5i16), (0, 0), (5, 3), (30, 14), (36, 20), (40, 2), (i16::MAX - 4, 0)];
        for format in [Format::Rgb565, Format::Mono1, Format::Gray2, Format::Gray4, Format::Index4] {
            let stride = row_stride_bytes(format, 37);
            for clip in clips {
                for tf in [Transform2D::IDENTITY, Transform2D::translate(2, -1)] {
                    for (x, y) in positions {
                        for (w, h) in [(13u8, 16u8), (8, 4), (1, 1)] {
                            for back in [None, Some(bg)] {
                                let mut a = [0x3Cu8; 37 * 21 * 2];
                                let mut b = a;
                                let mut fast = PixelBuffer::new(&mut a, format, 37, 21).unwrap();
                                let mut slow = PixelBuffer::new(&mut b, format, 37, 21).unwrap();
                                for p in [&mut fast, &mut slow] {
                                    p.set_clip(clip);
                                    p.set_transform(tf);
                                }
                                fast.draw_bitmap_1bpp(x, y, w, h, &glyph, fg, back);
                                slow.draw_bitmap_1bpp_slow(x, y, w, h, &glyph, fg, back);
                                fast.fill_rect(Rect::new(x, y, w as i16, 3), bg);
                                reference_fill(&mut slow, Rect::new(x, y, w as i16, 3), bg);
                                let n = stride * 21;
                                assert_eq!(&a[..n], &b[..n], "{format:?} {clip:?} {x},{y} {w}x{h}");
                            }
                        }
                    }
                }
            }
        }
    }
}
