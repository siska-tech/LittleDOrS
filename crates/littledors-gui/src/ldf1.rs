//! APP-1 additive extension: `FontProvider` over the SDK's LDF1 face.
//!
//! LittleDOʳS media from Stage 2 onward ship `/assets/face.ldf` as LDF1
//! (8×16 or 6×13, GNU Unifont-JP, OFL-1.1). RP2350 GENERAL maps it through the
//! existing VFS immutable map, so the XAP can borrow it without a copy. This
//! adapter lets the existing widget renderer and `draw_text` use those real
//! glyphs instead of `BuiltinFont` patterns. No glyph data is duplicated: the
//! SDK `BorrowedFace` does the lookup; only LDF1's fixed 2 B rows are repacked
//! to the `ceil(w / 8)` B rows that `draw_bitmap_1bpp` expects.
use crate::font::FontProvider;
use littledors_sdk::font::{BorrowedFace, RECORD};

pub struct Ldf1Font<'a> {
    face: BorrowedFace<'a>,
    half: u8,
    height: u8,
    pitch: u8,
    /// APP-7: the printable ASCII bitmaps as one validated slice of
    /// `ASCII_COUNT` consecutive records (`RECORD` B apart), or `None` when
    /// the face does not store them contiguously. Lookup is then direct.
    ascii: Option<&'a [u8]>,
}

const ASCII_FIRST: u32 = 0x20;
const ASCII_COUNT: usize = 95;

impl<'a> Ldf1Font<'a> {
    /// `pitch` is the line pitch; Vietnamese needs at least 13 px
    /// (`font::VIETNAMESE_MIN_LINE_PITCH`), which both LDF1 sizes satisfy.
    pub fn new(face: BorrowedFace<'a>, extra_leading: u8) -> Self {
        let (half, height, _) = face.face().metrics();
        Self { face, half, height, pitch: height.saturating_add(extra_leading), ascii: None }
    }

    fn width(&self, scalar: char) -> u8 {
        if crate::font::wide(scalar) { self.half * 2 } else { self.half }
    }

    fn bitmap(&self, scalar: char) -> Option<&'a [u8; 32]> {
        let index = (scalar as u32).wrapping_sub(ASCII_FIRST) as usize;
        if let Some(run) = self.ascii
            && index < ASCII_COUNT
        {
            let at = index * RECORD;
            return run.get(at..at + 32)?.first_chunk::<32>();
        }
        self.face.glyph(scalar).ok().flatten()
    }

    pub fn open(bytes: &'a [u8], extra_leading: u8) -> Option<Self> {
        let mut font = Self::new(BorrowedFace::open(bytes).ok()?, extra_leading);
        font.ascii = ascii_run(&font.face, bytes);
        Some(font)
    }

    /// True if the face has a bitmap for `scalar` (tofu otherwise).
    pub fn covers(&self, scalar: char) -> bool {
        matches!(self.face.glyph(scalar), Ok(Some(_)))
    }
}

impl FontProvider for Ldf1Font<'_> {
    fn half_width(&self) -> u8 {
        self.half
    }

    fn full_width(&self) -> u8 {
        self.half * 2
    }

    fn height(&self) -> u8 {
        self.height
    }

    fn line_pitch(&self) -> u8 {
        self.pitch
    }

    fn glyph_size(&self, scalar: char) -> Option<(u8, u8)> {
        Some((self.width(scalar), self.height))
    }

    fn rasterize_glyph(&self, scalar: char, out: &mut [u8; 32]) -> (u8, u8) {
        let width = self.width(scalar);
        let rows = usize::from(self.height).min(16);
        let rb = usize::from(width).div_ceil(8);
        match self.bitmap(scalar) {
            // LDF1 rows are 2 B and the SDK lookup guarantees every bit past
            // the glyph width and height is clear, so a 2 B-row glyph is the
            // record itself and a 1 B-row glyph is its left bytes.
            Some(bitmap) if rb == 2 => *out = *bitmap,
            Some(bitmap) => {
                *out = [0; 32];
                for (dst, src) in out[..rows * rb].chunks_exact_mut(rb).zip(bitmap.chunks_exact(2)) {
                    dst.copy_from_slice(&src[..rb]);
                }
            }
            None => {
                *out = [0; 32];
                // Visible box for a missing glyph, never a blank.
                let rb = usize::from(width).div_ceil(8);
                for y in 1..rows.saturating_sub(1) {
                    for x in 1..usize::from(width).saturating_sub(1) {
                        if y == 1 || y + 2 == rows || x == 1 || x + 2 == usize::from(width) {
                            out[y * rb + x / 8] |= 0x80 >> (x % 8);
                        }
                    }
                }
            }
        }
        (width, self.height)
    }
}

/// Every printable ASCII bitmap, each validated by the SDK lookup, must sit
/// exactly `RECORD` bytes after the previous one inside `bytes`; otherwise
/// there is no fast path. Addresses are only compared, never dereferenced.
fn ascii_run<'a>(face: &BorrowedFace<'a>, bytes: &'a [u8]) -> Option<&'a [u8]> {
    let origin = bytes.as_ptr() as usize;
    let base = (face.glyph(' ').ok()??.as_ptr() as usize).checked_sub(origin)?;
    for k in 1..ASCII_COUNT {
        let c = char::from_u32(ASCII_FIRST + k as u32)?;
        let at = face.glyph(c).ok()??.as_ptr() as usize;
        if at.checked_sub(origin)? != base + k * RECORD {
            return None;
        }
    }
    bytes.get(base..base + (ASCII_COUNT - 1) * RECORD + 32)
}
