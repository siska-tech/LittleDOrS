//! Cell layout and clipped 1 bpp expansion through Display 1.0.
use crate::{Api, INVALID, IO, UNSUPPORTED, display as w, text};

use super::Face;

const EMPTY: w::Rect = w::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cell {
    pub rect: w::Rect,
    pub scalar: Option<char>,
    pub voicing: Option<char>,
}

/// Local byte cursor for repeated, bounded layout steps on the same text.
pub struct Layout {
    clip: w::Rect,
    face: Face,
    byte: usize,
    unit_start: usize,
    scroll: u32,
    row: u32,
    column: u32,
}

impl Layout {
    pub const fn new(face: Face, viewport: w::Rect) -> Self {
        Self::scrolled(face, viewport, 0)
    }

    pub const fn scrolled(face: Face, viewport: w::Rect, top_row: u16) -> Self {
        Self {
            clip: viewport,
            face,
            byte: 0,
            unit_start: 0,
            scroll: top_row as u32,
            row: 0,
            column: 0,
        }
    }

    pub const fn byte(&self) -> usize {
        self.byte
    }

    pub const fn last_unit(&self) -> core::ops::Range<usize> {
        self.unit_start..self.byte
    }

    pub fn next(&mut self, input: &str) -> Option<Cell> {
        let columns = u32::from(self.clip.width) / u32::from(self.face.half_width);
        if columns == 0 {
            return None;
        }
        let pitch = u32::from(self.face.height);
        for unit in text::Units::new(input.get(self.byte..)?) {
            self.unit_start = self.byte;
            self.byte += unit.len();
            if matches!(unit, "\n" | "\r\n") {
                self.row += 1;
                self.column = 0;
                continue;
            }
            if self.column == columns {
                self.row += 1;
                self.column = 0;
            }
            let base = unit.chars().next()?;
            let width = if base == '\t' {
                (4 - self.column % 4).min(columns - self.column)
            } else {
                u32::from(text::scalar_width(base))
            };
            // A two-column glyph in a one-column viewport is clipped, with its
            // original width still described by the cell rectangle.
            if self.column != 0 && self.column + width > columns {
                self.row += 1;
                self.column = 0;
            }
            if self.row < self.scroll {
                self.column = (self.column + width).min(columns);
                continue;
            }
            let y = (self.row - self.scroll) * pitch;
            if y >= u32::from(self.clip.height) {
                return None;
            }
            let width_px = u32::from(self.face.half_width);
            let rect = w::Rect {
                x: u16::try_from(u32::from(self.clip.x) + self.column * width_px).ok()?,
                y: u16::try_from(u32::from(self.clip.y) + y).ok()?,
                width: (width * width_px) as u16,
                height: self.face.height.into(),
            };
            self.column = (self.column + width).min(columns);
            let (scalar, voicing) = if base == '\t' {
                (Some(' '), None)
            } else if base.is_control() {
                (None, None)
            } else if matches!(base, '\u{ff66}'..='\u{ff9d}') && unit.chars().count() == 2 {
                (Some(base), unit.chars().nth(1))
            } else {
                (text::composed_scalar(unit), None)
            };
            return Some(Cell {
                rect,
                scalar,
                voicing,
            });
        }
        None
    }
}

pub fn intersect(a: w::Rect, b: w::Rect) -> Option<w::Rect> {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (u32::from(a.x) + u32::from(a.width)).min(u32::from(b.x) + u32::from(b.width));
    let bottom = (u32::from(a.y) + u32::from(a.height)).min(u32::from(b.y) + u32::from(b.height));
    if right <= u32::from(left) || bottom <= u32::from(top) {
        return None;
    }
    Some(w::Rect {
        x: left,
        y: top,
        width: (right - u32::from(left)) as u16,
        height: (bottom - u32::from(top)) as u16,
    })
}

/// Repaint whole cells touched by a dirty pixel rectangle, including any
/// adjacent half of a wide glyph. Clamp the expansion to the viewport.
pub fn dirty_cells(dirty: w::Rect, viewport: w::Rect, face: Face) -> Option<w::Rect> {
    let hit = intersect(dirty, viewport)?;
    let step = u16::from(face.half_width);
    let line = u16::from(face.height);
    let x = (hit.x - viewport.x).saturating_sub(step) / step * step;
    let right = ((hit.x - viewport.x) + hit.width)
        .div_ceil(step)
        .saturating_add(1)
        .saturating_mul(step)
        .min(viewport.width);
    let y = (hit.y - viewport.y) / line * line;
    let bottom = ((hit.y - viewport.y) + hit.height)
        .div_ceil(line)
        .saturating_mul(line)
        .min(viewport.height);
    Some(w::Rect {
        x: viewport.x + x,
        y: viewport.y + y,
        width: right - x,
        height: bottom - y,
    })
}

#[derive(Clone, Copy)]
pub struct Ink {
    /// RGB565 words or INDEX4 indices according to the active display format.
    pub foreground: u16,
    pub background: u16,
}

pub type Packet = [u8; w::WORKER_BYTES];

/// One clipped glyph or blank tile. Caller supplies the single transfer window.
/// Missing glyphs preserve cell extent and use a visible outline. Missing
/// printable ASCII can use the existing built-in 8×8 glyph.
pub fn raster(
    packet: &mut Packet,
    caps: w::Caps,
    generation: u32,
    cell: Cell,
    clip: w::Rect,
    face: Face,
    bitmap: Option<&[u8; 32]>,
    ascii: Option<&[u8; 1024]>,
    ink: Ink,
) -> Result<usize, i32> {
    let bounds = w::Rect {
        x: 0,
        y: 0,
        width: caps.width,
        height: caps.height,
    };
    let Some(rect) = intersect(cell.rect, clip).and_then(|rect| intersect(rect, bounds)) else {
        return Ok(0);
    };
    let index = match caps.format {
        w::Format::Index4 if ink.foreground <= 15 && ink.background <= 15 => true,
        w::Format::Rgb565 => false,
        _ => return Err(UNSUPPORTED),
    };
    let stride = if index {
        u32::from(rect.width).div_ceil(2)
    } else {
        u32::from(rect.width) * 2
    };
    let bytes = caps.layout(caps.format, rect, stride)?;
    packet[..w::HEADER].copy_from_slice(&w::header(
        w::TRANSFER,
        caps.format as u8,
        generation,
        0,
        rect,
        stride,
    ));
    let from_x = usize::from(rect.x - cell.rect.x);
    let from_y = usize::from(rect.y - cell.rect.y);
    let width = usize::from(cell.rect.width);
    let height = usize::from(cell.rect.height);
    let letter = cell.scalar.filter(|&c| matches!(c, ' '..='~'));
    let space = cell.scalar == Some(' ');
    for (dy, output) in packet[w::HEADER..w::HEADER + bytes]
        .chunks_exact_mut(stride as usize)
        .enumerate()
    {
        let y = from_y + dy;
        if index {
            output.fill(0);
        }
        for dx in 0..usize::from(rect.width) {
            let x = from_x + dx;
            let set = if space {
                false
            } else if let Some(bitmap) = bitmap {
                y < usize::from(face.height)
                    && x < 16
                    && bitmap[y * 2 + x / 8] & (0x80 >> (x % 8)) != 0
            } else if let Some((c, ascii)) = letter.zip(ascii) {
                // Use the established ASCII asset on an 8×16 face. Scale only
                // when the comparison face uses a six-pixel half cell.
                let sx = x * 8 / usize::from(face.half_width);
                let sy = y * 8 / usize::from(face.height);
                sx < 8 && sy < 8 && ascii[c as usize * 8 + sy] & (1 << sx) != 0
            } else {
                x == 0 || y == 0 || x + 1 == width || y + 1 == height
            };
            let voiced = match cell.voicing {
                Some('\u{ff9e}') => matches!((x, y), (4, 0) | (5, 1) | (6, 0) | (7, 1)),
                Some('\u{ff9f}') => matches!((x, y), (6, 0) | (5, 1) | (7, 1) | (6, 2)),
                _ => false,
            };
            let color = if set || voiced {
                ink.foreground
            } else {
                ink.background
            };
            if index {
                output[dx / 2] |= (color as u8) << if dx % 2 == 0 { 4 } else { 0 };
            } else {
                output[dx * 2..dx * 2 + 2].copy_from_slice(&color.to_le_bytes());
            }
        }
    }
    Ok(w::HEADER + bytes)
}

pub struct Display<'a> {
    api: &'a Api,
    owner: u32,
}

impl<'a> Display<'a> {
    /// # Safety
    /// API/context must be the current XAP's, and all submitted buffers must
    /// reside in its allowed memory.
    pub const unsafe fn new(api: &'a Api, owner: u32) -> Self {
        Self { api, owner }
    }

    fn call(&self, request: &[u8]) -> Result<[u8; w::RESPONSE], i32> {
        let mut answer = [0; w::RESPONSE];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                w::DISPATCH,
                request.as_ptr(),
                request.len() as u32,
                answer.as_mut_ptr(),
                w::RESPONSE as u32,
            )
        };
        if status != 0 {
            return Err(status);
        }
        if answer[..3] != request[..3] {
            return Err(IO);
        }
        Ok(answer)
    }

    pub fn query(&self) -> Result<w::Caps, i32> {
        let caps = self.call(&w::header(w::QUERY, 0, 0, 0, EMPTY, 0))?;
        let field = |at| u16::from_le_bytes([caps[at], caps[at + 1]]);
        Ok(w::Caps {
            format: caps[3].try_into()?,
            width: field(8),
            height: field(10),
            cell_pixels: (field(12) != 0 && field(14) != 0).then(|| (field(12), field(14))),
            max_bytes: field(16),
            partial: field(18) & 1 != 0,
        })
    }

    pub fn acquire(&self) -> Result<w::Handle, i32> {
        let reply = self.call(&w::header(w::ACQUIRE, 0, 0, 0, EMPTY, 0))?;
        let display = word(&reply, 4);
        let generation = word(&reply, 8);
        if generation == 0 || display == 0 {
            Err(IO)
        } else {
            Ok(w::Handle {
                display,
                owner: self.owner,
                generation,
            })
        }
    }

    fn ticket(&self, request: &[u8], kind: w::Kind, handle: w::Handle) -> Result<w::Fence, i32> {
        if handle.owner != self.owner {
            return Err(INVALID);
        }
        let reply = self.call(request)?;
        let ticket = word(&reply, 4);
        if ticket == 0 || reply[3] != kind as u8 {
            return Err(IO);
        }
        Ok(w::Fence {
            handle,
            ticket,
            kind,
        })
    }

    pub fn transfer(&self, handle: w::Handle, packet: &[u8]) -> Result<w::Fence, i32> {
        if !packet.get(2).is_some_and(|&op| op == w::TRANSFER)
            || packet.len() < w::HEADER
            || word(packet, 4) != handle.generation
        {
            return Err(INVALID);
        }
        self.ticket(packet, w::Kind::Transfer, handle)
    }

    pub fn present(&self, handle: w::Handle, rect: w::Rect) -> Result<w::Fence, i32> {
        self.ticket(
            &w::header(w::PRESENT, 0, handle.generation, 0, rect, 0),
            w::Kind::Present,
            handle,
        )
    }

    /// Acknowledge a terminal ticket before submitting the next transfer.
    pub fn poll(&self, fence: w::Fence) -> Result<Option<w::Outcome>, i32> {
        let answer = self.fence_op(w::POLL, fence)?;
        match answer[3] {
            0 => Ok(None),
            1 => Ok(Some(w::Outcome::Complete)),
            2 => Ok(Some(w::Outcome::Cancelled)),
            3 => Ok(Some(w::Outcome::Failed)),
            _ => Err(IO),
        }
    }

    fn fence_op(&self, op: u8, fence: w::Fence) -> Result<[u8; w::RESPONSE], i32> {
        if fence.handle.owner != self.owner {
            return Err(INVALID);
        }
        self.call(&w::header(
            op,
            fence.kind as u8,
            fence.handle.generation,
            fence.ticket,
            EMPTY,
            0,
        ))
    }

    pub fn cancel(&self, fence: w::Fence) -> Result<(), i32> {
        self.fence_op(w::CANCEL, fence).map(|_| ())
    }

    /// A successful STOP requests quiescence. The existing Core worker
    /// completes the stop handshake after the caller yields.
    pub fn stop(&self, handle: w::Handle) -> Result<(), i32> {
        if handle.owner != self.owner {
            return Err(INVALID);
        }
        self.call(&w::header(w::STOP, 0, handle.generation, 0, EMPTY, 0))
            .map(|_| ())
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
