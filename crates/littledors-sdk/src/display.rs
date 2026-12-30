//! Display 1.0 geometry and process-local contract types.
use crate::{INVALID, UNSUPPORTED};

pub const DISPATCH: u32 = 0x0012_0000;
pub const VERSION: [u8; 2] = [1, 0];
pub const MAX_TRANSFER: usize = 640;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    AsciiCell = 1,
    Mono1 = 2,
    Gray2 = 3,
    Gray4 = 4,
    Rgb565 = 5,
    /// Packed indices, with the first pixel in the high nibble of each row.
    Index4 = 6,
}

impl Format {
    pub const fn bits(self) -> u32 {
        match self {
            Self::AsciiCell => 8,
            Self::Mono1 => 1,
            Self::Gray2 => 2,
            Self::Gray4 | Self::Index4 => 4,
            Self::Rgb565 => 16,
        }
    }

    pub const fn levels(self) -> u16 {
        match self {
            Self::Mono1 => 2,
            Self::Gray2 => 4,
            Self::Gray4 | Self::Index4 => 16,
            Self::AsciiCell | Self::Rgb565 => 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caps {
    pub format: Format,
    pub width: u16,
    pub height: u16,
    pub cell_pixels: Option<(u16, u16)>,
    pub max_bytes: u16,
    pub partial: bool,
}

impl Caps {
    pub fn check(self, rect: Rect) -> Result<(), i32> {
        if rect.width == 0
            || rect.height == 0
            || u32::from(rect.x) + u32::from(rect.width) > u32::from(self.width)
            || u32::from(rect.y) + u32::from(rect.height) > u32::from(self.height)
        {
            return Err(INVALID);
        }
        Ok(())
    }

    pub fn layout(self, format: Format, rect: Rect, stride: u32) -> Result<usize, i32> {
        self.check(rect)?;
        if self.format != format {
            return Err(UNSUPPORTED);
        }
        let row = (u32::from(rect.width) * format.bits()).div_ceil(8);
        if stride < row {
            return Err(INVALID);
        }
        let size = stride
            .checked_mul(u32::from(rect.height) - 1)
            .and_then(|prefix| prefix.checked_add(row))
            .ok_or(INVALID)?;
        if size > u32::from(self.max_bytes) || size > MAX_TRANSFER as u32 {
            return Err(INVALID);
        }
        Ok(size as usize)
    }

    pub fn check_present(self, rect: Rect) -> Result<(), i32> {
        self.check(rect)?;
        if !self.partial
            && (rect.x != 0
                || rect.y != 0
                || rect.width != self.width
                || rect.height != self.height)
        {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handle {
    pub display: u32,
    pub owner: u32,
    pub generation: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Transfer = 1,
    Present = 2,
    Palette = 3,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fence {
    pub handle: Handle,
    pub ticket: u32,
    pub kind: Kind,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Complete = 1,
    Cancelled = 2,
    Failed = 3,
}

pub const HEADER: usize = 24;
pub const RESPONSE: usize = 20;
pub const QUERY: u8 = 0;
pub const ACQUIRE: u8 = 1;
pub const TRANSFER: u8 = 2;
pub const PRESENT: u8 = 3;
pub const POLL: u8 = 4;
pub const CANCEL: u8 = 5;
pub const STOP: u8 = 6;
/// Display 1.1 extension. Palette entries are 16 little-endian RGB444 words.
pub const PALETTE_VERSION: [u8; 2] = [1, 1];
pub const PALETTE_QUERY: u8 = 7;
pub const PALETTE_SET: u8 = 8;
pub const PALETTE_BYTES: usize = 32;

pub fn header(
    op: u8,
    tag: u8,
    generation: u32,
    ticket: u32,
    rect: Rect,
    stride: u32,
) -> [u8; HEADER] {
    let mut out = [0; HEADER];
    out[..4].copy_from_slice(&[VERSION[0], VERSION[1], op, tag]);
    out[4..8].copy_from_slice(&generation.to_le_bytes());
    out[8..12].copy_from_slice(&ticket.to_le_bytes());
    for (field, value) in
        out[12..20]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip([rect.x, rect.y, rect.width, rect.height])
    {
        field.copy_from_slice(&value.to_le_bytes());
    }
    out[20..].copy_from_slice(&stride.to_le_bytes());
    out
}

impl TryFrom<u8> for Format {
    type Error = i32;

    fn try_from(tag: u8) -> Result<Self, i32> {
        match tag {
            1 => Ok(Self::AsciiCell),
            2 => Ok(Self::Mono1),
            3 => Ok(Self::Gray2),
            4 => Ok(Self::Gray4),
            5 => Ok(Self::Rgb565),
            6 => Ok(Self::Index4),
            _ => Err(UNSUPPORTED),
        }
    }
}

/// Private-to-profile worker transport, invoked only in a bounded IPC frame.
pub const WORKER: u32 = DISPATCH + 1;
pub const WORKER_ACK: u32 = DISPATCH + 2;
pub const WORKER_BYTES: usize = HEADER + MAX_TRANSFER;
pub const WORKER_PROBE: u32 = 0x4431_0000;
pub const WORKER_TURN: u32 = WORKER_PROBE + 1;
pub const WORKER_STOP: u32 = WORKER_PROBE + 2;
pub const WORKER_TERMINAL: u32 = WORKER_PROBE + 3;
pub const WORKER_CELL: i32 = 0x4431_0001;
pub const WORKER_MONO: i32 = 0x4431_0002;
pub const WORKER_RGB_FIXTURE: i32 = 0x4431_0003;
pub const WORKER_PICOCALC_RGB: i32 = 0x4431_0004;
pub const WORKER_KAGURA_INDEX: i32 = 0x4431_0005;
pub const WORKER_TERMINAL_FLUSH: u32 = 0x4431_0105;
