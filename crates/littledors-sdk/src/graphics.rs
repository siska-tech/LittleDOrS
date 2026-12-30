//! Bounded drawing into a caller-owned MONO1 tile.
use crate::INVALID;
use crate::display::{Caps, Format, Rect};

pub type GlyphId = u16;

/// A font adapter maps code points to glyph IDs before looking up bitmaps.
/// A bitmap row uses the high bits first, with width between 1 and 8.
pub trait MonoFont {
    fn lookup(&self, ascii: u8) -> Option<GlyphId>;
    fn bitmap(&self, glyph: GlyphId) -> Option<(u8, &[u8])>;
}

pub struct MonoTile<'a> {
    bytes: &'a mut [u8],
    width: u16,
    height: u16,
    stride: usize,
}

impl<'a> MonoTile<'a> {
    pub fn new(bytes: &'a mut [u8], width: u16, height: u16, stride: u32) -> Result<Self, i32> {
        let caps = Caps {
            format: Format::Mono1,
            width,
            height,
            cell_pixels: None,
            max_bytes: crate::display::MAX_TRANSFER as u16,
            partial: true,
        };
        let whole = Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let length = caps.layout(Format::Mono1, whole, stride)?;
        let bytes = bytes.get_mut(..length).ok_or(INVALID)?;
        // A single-row tile never steps by its nominal stride.
        let stride = if height == 1 { 0 } else { stride as usize };
        Ok(Self {
            bytes,
            width,
            height,
            stride,
        })
    }

    pub fn fill(&mut self, rect: Rect, on: bool) -> Result<(), i32> {
        self.check(rect)?;
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                self.pixel(x, y, on);
            }
        }
        Ok(())
    }

    pub fn draw_glyph(
        &mut self,
        x: u16,
        y: u16,
        font: &impl MonoFont,
        glyph: GlyphId,
    ) -> Result<(), i32> {
        let (width, rows) = font.bitmap(glyph).ok_or(crate::UNSUPPORTED)?;
        if width == 0 || width > 8 {
            return Err(INVALID);
        }
        let height = u16::try_from(rows.len()).map_err(|_| INVALID)?;
        self.check(Rect {
            x,
            y,
            width: u16::from(width),
            height,
        })?;
        for (dy, &row) in (0..height).zip(rows) {
            for dx in 0..width {
                self.pixel(x + u16::from(dx), y + dy, row & (0x80 >> dx) != 0);
            }
        }
        Ok(())
    }

    fn check(&self, rect: Rect) -> Result<(), i32> {
        if rect.width == 0
            || rect.height == 0
            || u32::from(rect.x) + u32::from(rect.width) > u32::from(self.width)
            || u32::from(rect.y) + u32::from(rect.height) > u32::from(self.height)
        {
            return Err(INVALID);
        }
        Ok(())
    }

    fn pixel(&mut self, x: u16, y: u16, on: bool) {
        let mask = 0x80 >> (x % 8);
        let byte = &mut self.bytes[usize::from(y) * self.stride + usize::from(x / 8)];
        *byte = (*byte & !mask) | if on { mask } else { 0 };
    }
}
